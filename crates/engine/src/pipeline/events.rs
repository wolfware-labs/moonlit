//! The queue between a running pipeline and whatever renders its events.

use crate::logging::LogLevel;
use crate::pipeline::model::PipelineEvent;
use crate::plugin::host::HostEventSink;
use std::pin::Pin;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{mpsc, watch};

/// How many bytes of events may wait for the reader before a plugin that logs is paused.
const MAX_BACKLOG: usize = 256 * 1024;

struct Queued {
  event: PipelineEvent,
  size: usize,
}

/// Opens the queue a pipeline writes its events to. Nothing sent is lost while the receiver lives. A plugin that logs
/// waits while more than 256 KiB of events are unread, so the caller must read during `Pipeline::load` and
/// `Pipeline::run`, or drop the receiver, which ends every wait.
#[must_use]
pub fn event_channel() -> (EventSender, EventReceiver) {
  let (queue, unread) = mpsc::unbounded_channel();
  let backlog = watch::Sender::new(0);
  let sender = EventSender {
    queue,
    backlog: backlog.clone(),
  };
  (sender, EventReceiver { queue: unread, backlog })
}

#[derive(Clone)]
pub struct EventSender {
  queue: mpsc::UnboundedSender<Queued>,
  backlog: watch::Sender<usize>,
}

impl EventSender {
  /// Queues `event` at once, whatever the backlog. A caller a plugin can drive waits for [`EventSender::room`] after.
  pub(crate) fn send(&self, event: PipelineEvent) {
    let size = size_of::<Queued>() + text_len(&event);
    self.backlog.send_if_modified(|backlog| {
      *backlog += size;
      false
    });
    let _ = self.queue.send(Queued { event, size });
  }

  /// Queues a progress update only when there is room. Later updates replace the same status.
  pub(crate) fn offer(&self, event: PipelineEvent) {
    if self.has_room(*self.backlog.borrow()) {
      self.send(event);
    }
  }

  /// Waits until the reader has caught up to [`MAX_BACKLOG`] or is gone. Dropping the wait loses no event.
  pub(crate) async fn room(&self) {
    let _ = self.backlog.subscribe().wait_for(|backlog| self.has_room(*backlog)).await;
  }

  fn has_room(&self, backlog: usize) -> bool {
    backlog <= MAX_BACKLOG || self.queue.is_closed()
  }
}

impl HostEventSink for EventSender {
  fn log(&self, step: &str, level: LogLevel, message: &str) {
    self.send(PipelineEvent::StepLog {
      step: step.to_string(),
      level,
      message: message.to_string(),
    });
  }

  fn progress(&self, step: &str, message: &str) {
    self.send(PipelineEvent::StepProgress {
      step: step.to_string(),
      message: message.to_string(),
    });
  }

  fn ready(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
    Box::pin(self.room())
  }
}

pub struct EventReceiver {
  queue: mpsc::UnboundedReceiver<Queued>,
  backlog: watch::Sender<usize>,
}

impl EventReceiver {
  /// The next event, or `None` once every sender is gone and the queue is empty.
  pub async fn recv(&mut self) -> Option<PipelineEvent> {
    let queued = self.queue.recv().await?;
    Some(self.take(queued))
  }

  /// [`EventReceiver::recv`] for a reader on a thread of its own, such as one that writes to a terminal.
  pub fn blocking_recv(&mut self) -> Option<PipelineEvent> {
    let queued = self.queue.blocking_recv()?;
    Some(self.take(queued))
  }

  pub fn try_recv(&mut self) -> Result<PipelineEvent, TryRecvError> {
    let queued = self.queue.try_recv()?;
    Ok(self.take(queued))
  }

  fn take(&self, queued: Queued) -> PipelineEvent {
    self.backlog.send_if_modified(|backlog| {
      *backlog -= queued.size;
      *backlog <= MAX_BACKLOG
    });
    queued.event
  }
}

impl Drop for EventReceiver {
  fn drop(&mut self) {
    self.queue.close();
    self.backlog.send_modify(|_| {});
  }
}

/// The bytes of the text in `event` that grows with what a plugin does. The other events come once per plugin or run,
/// or take their text from the release file.
fn text_len(event: &PipelineEvent) -> usize {
  match event {
    PipelineEvent::StepLog { step, message, .. } | PipelineEvent::StepProgress { step, message } => step.len() + message.len(),
    PipelineEvent::StepFinished { result, .. } => {
      result.error_message.as_deref().map_or(0, str::len) + result.warnings.iter().map(String::len).sum::<usize>()
    }
    _ => 0,
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::pipeline::StepResult;
  use std::time::Duration;

  const LINE: usize = 1024;

  fn line(n: usize) -> String {
    format!("{n:0LINE$}")
  }

  async fn is_paused(sender: &EventSender) -> bool {
    tokio::time::timeout(Duration::from_millis(50), sender.room()).await.is_err()
  }

  fn fill(sender: &EventSender) -> usize {
    for sent in 0..=MAX_BACKLOG / LINE {
      if !sender.has_room(*sender.backlog.borrow()) {
        return sent;
      }
      sender.log("s", LogLevel::Info, &line(sent));
    }
    panic!("the backlog is not full after {MAX_BACKLOG} bytes of lines");
  }

  #[tokio::test]
  async fn a_writer_waits_past_the_backlog_and_goes_on_once_a_line_is_read() {
    let (sender, mut receiver) = event_channel();
    fill(&sender);
    assert!(is_paused(&sender).await);

    receiver.try_recv().unwrap();

    assert!(!is_paused(&sender).await);
  }

  #[tokio::test(flavor = "multi_thread")]
  async fn a_waiting_writer_is_woken_by_the_reader_and_by_its_end() {
    for read in [true, false] {
      let (sender, mut receiver) = event_channel();
      fill(&sender);
      let writer = tokio::spawn(async move { sender.room().await });
      tokio::time::sleep(Duration::from_millis(50)).await;
      assert!(!writer.is_finished());

      if read {
        receiver.try_recv().unwrap();
        tokio::time::timeout(Duration::from_secs(5), writer).await.unwrap().unwrap();
      } else {
        drop(receiver);
        tokio::time::timeout(Duration::from_secs(5), writer).await.unwrap().unwrap();
      }
    }
  }

  #[tokio::test]
  async fn progress_is_dropped_only_while_the_backlog_is_full() {
    let (sender, mut receiver) = event_channel();
    let pull = |received| PipelineEvent::PluginPullProgress {
      name: "tp".to_string(),
      received,
      total: None,
    };
    sender.offer(pull(1));
    assert_eq!(receiver.try_recv(), Ok(pull(1)));
    let sent = fill(&sender);
    sender.offer(pull(2));
    for _ in 0..sent {
      assert!(matches!(receiver.try_recv(), Ok(PipelineEvent::StepLog { .. })));
    }
    assert!(receiver.try_recv().is_err());
    assert_eq!(*sender.backlog.borrow(), 0);
  }

  #[test]
  fn a_blocking_reader_gets_what_was_sent_and_then_the_end() {
    let (sender, mut receiver) = event_channel();
    sender.progress("s", "half");
    drop(sender);
    let expected = PipelineEvent::StepProgress {
      step: "s".to_string(),
      message: "half".to_string(),
    };
    assert_eq!(receiver.blocking_recv(), Some(expected));
    assert_eq!(receiver.blocking_recv(), None);
  }

  #[tokio::test]
  async fn a_line_from_outside_a_step_counts_toward_the_backlog() {
    let (sender, _receiver) = event_channel();
    sender.log("", LogLevel::Info, &"x".repeat(MAX_BACKLOG));
    assert!(is_paused(&sender).await);
  }

  #[tokio::test]
  async fn the_errors_and_warnings_of_a_finished_step_count_toward_the_backlog() {
    let half = "x".repeat(MAX_BACKLOG / 2 + 1);
    let finished = |error: Option<&String>, warnings: Vec<String>| PipelineEvent::StepFinished {
      step: "s".to_string(),
      result: StepResult {
        name: "s".to_string(),
        successful: false,
        skipped: false,
        duration: Duration::ZERO,
        error_message: error.cloned(),
        warnings,
      },
    };
    for (event, paused) in [
      (finished(Some(&half), vec![]), false),
      (finished(None, vec![half.clone()]), false),
      (finished(Some(&half), vec![half.clone()]), true),
      (finished(None, vec![half.clone(), half.clone()]), true),
    ] {
      let (sender, mut receiver) = event_channel();
      sender.send(event);
      assert_eq!(is_paused(&sender).await, paused);
      receiver.try_recv().unwrap();
      assert_eq!(*sender.backlog.borrow(), 0);
    }
  }
}

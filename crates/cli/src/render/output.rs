use super::{Header, Renderer};
use moonlit_engine::pipeline::EventReceiver;
use std::time::Duration;
use tokio::sync::{oneshot, watch};

/// How long a canceled or timed-out run waits for a reader that stops taking events.
const READER_GRACE: Duration = Duration::from_secs(5);

/// Prints the final report, including any error.
pub type Report = Box<dyn FnOnce() + Send>;

/// The thread that prints a run.
pub struct Output {
  report: oneshot::Sender<Report>,
  printed: watch::Receiver<()>,
}

impl Output {
  /// Prints events on a dedicated thread. A blocked write on a runtime thread would keep the runtime
  /// from shutting down.
  #[must_use]
  pub fn start(mut renderer: Box<dyn Renderer>, header: Header, mut events: EventReceiver) -> Self {
    let (report, last) = oneshot::channel::<Report>();
    let (progress, printed) = watch::channel(());
    std::thread::spawn(move || {
      renderer.header(&header);
      while let Some(event) = events.blocking_recv() {
        renderer.handle(&event);
        progress.send_replace(());
      }
      renderer.finish();
      if let Ok(report) = last.blocking_recv() {
        report();
      }
    });
    Self { report, printed }
  }

  /// Prints `report` after the last event. Returns false if the reader stalls for [`READER_GRACE`]
  /// after `stopped` resolves. In that case the reader loses any remaining output.
  pub async fn finish(self, report: Option<Report>, stopped: impl Future<Output = ()>) -> bool {
    let Self { report: last, printed } = self;
    match report {
      Some(report) => drop(last.send(report)),
      None => drop(last),
    }
    wait_for_reader(printed, stopped).await
  }
}

/// Returns true when the printing thread closes `printed` and false if the wait times out.
async fn wait_for_reader(mut printed: watch::Receiver<()>, stopped: impl Future<Output = ()>) -> bool {
  tokio::select! {
    biased;
    () = async { while printed.changed().await.is_ok() {} } => return true,
    () = stopped => {}
  }
  loop {
    match tokio::time::timeout(READER_GRACE, printed.changed()).await {
      Ok(Ok(())) => {}
      Ok(Err(_)) => return true,
      Err(_) => return false,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::render::fixtures::header;
  use crate::render::json::JsonRenderer;
  use moonlit_engine::logging::LogLevel;
  use moonlit_engine::pipeline::event_channel;
  use moonlit_engine::plugin::host::HostEventSink;
  use std::future::{pending, ready};
  use tokio::time::{Instant, sleep};

  /// Simulates a reader that makes progress `times` times at intervals of `every` seconds.
  async fn waited(every: u64, times: u32, stopped: impl Future<Output = ()>) -> (bool, u64) {
    let (progress, printed) = watch::channel(());
    tokio::spawn(async move {
      for _ in 0..times {
        sleep(Duration::from_secs(every)).await;
        progress.send_replace(());
      }
    });
    let start = Instant::now();
    (wait_for_reader(printed, stopped).await, start.elapsed().as_secs())
  }

  #[tokio::test(start_paused = true)]
  async fn a_run_that_was_not_stopped_waits_for_its_reader_without_a_limit() {
    assert_eq!(waited(3600, 2, pending()).await, (true, 7200));
  }

  #[tokio::test(start_paused = true)]
  async fn a_stopped_run_waits_while_its_reader_takes_something() {
    assert_eq!(waited(4, 10, ready(())).await, (true, 40));
  }

  #[tokio::test(start_paused = true)]
  async fn a_stopped_run_gives_up_a_reader_that_takes_nothing() {
    assert_eq!(waited(3600, 1, ready(())).await, (false, 5));
  }

  #[tokio::test(start_paused = true)]
  async fn a_cancel_during_the_wait_starts_the_limit() {
    assert_eq!(waited(3600, 1, sleep(Duration::from_secs(60))).await, (false, 65));
  }

  #[tokio::test]
  async fn every_printed_event_counts_as_progress() {
    let (sender, events) = event_channel();
    let mut output = Output::start(Box::new(JsonRenderer::new(std::io::sink())), header(None, &[]), events);
    for line in ["first", "second"] {
      sender.log("s1", LogLevel::Info, line);
      tokio::time::timeout(Duration::from_secs(30), output.printed.changed())
        .await
        .expect("the event counts as progress")
        .expect("the printing thread still runs");
    }
  }
}

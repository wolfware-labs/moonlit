use std::io::{self, Write, stderr};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Debug, PartialEq, Eq)]
pub enum SignalAction {
  Cancel,
  HardAbort,
}

#[must_use]
pub fn decide(count: u32) -> SignalAction {
  if count <= 1 {
    SignalAction::Cancel
  } else {
    SignalAction::HardAbort
  }
}

/// How long [`Notice::printed`] waits when nobody reads stderr.
const NOTICE_LIMIT: Duration = Duration::from_secs(5);

/// The line that the first Ctrl-C prints.
pub struct Notice(oneshot::Receiver<()>);

impl Notice {
  /// Waits until the line is out, so that a canceled run does not end before it.
  pub async fn printed(self) {
    let _ = tokio::time::timeout(NOTICE_LIMIT, self.0).await;
  }
}

/// Cancels `cancel` on the first Ctrl-C and ends the process on the second. A Ctrl-C counts from the moment this returns.
#[must_use]
pub fn spawn_watcher(cancel: CancellationToken) -> Notice {
  let (printed, notice) = oneshot::channel();
  let mut printed = Some(printed);
  let interrupts = interrupts();
  tokio::spawn(async move {
    let Ok(mut interrupts) = interrupts else {
      return;
    };
    let mut count = 0u32;
    while interrupts.recv().await.is_some() {
      count += 1;
      match decide(count) {
        SignalAction::Cancel => {
          cancel.cancel();
          // A stuck reader blocks this write, and the next Ctrl-C must still be seen.
          let printed = printed.take();
          std::thread::spawn(move || {
            let _ = writeln!(stderr(), "\nCancelling… (press Ctrl-C again to abort)");
            drop(printed);
          });
        }
        SignalAction::HardAbort => std::process::exit(130),
      }
    }
  });
  Notice(notice)
}

#[cfg(unix)]
fn interrupts() -> io::Result<tokio::signal::unix::Signal> {
  tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
}

#[cfg(windows)]
fn interrupts() -> io::Result<tokio::signal::windows::CtrlC> {
  tokio::signal::windows::ctrl_c()
}

#[cfg(test)]
mod tests {
  use super::*;
  use tokio::time::{Instant, timeout};

  #[test]
  fn first_interrupt_cancels_and_later_ones_abort() {
    assert_eq!(decide(0), SignalAction::Cancel);
    assert_eq!(decide(1), SignalAction::Cancel);
    assert_eq!(decide(2), SignalAction::HardAbort);
    assert_eq!(decide(7), SignalAction::HardAbort);
  }

  #[tokio::test]
  async fn watcher_leaves_the_token_alone_without_a_signal() {
    let cancel = CancellationToken::new();
    let _notice = spawn_watcher(cancel.clone());
    tokio::task::yield_now().await;
    assert!(!cancel.is_cancelled());
  }

  async fn waited(notice: Notice) -> u64 {
    let start = Instant::now();
    timeout(Duration::from_secs(60), notice.printed())
      .await
      .expect("the wait has a limit");
    start.elapsed().as_secs()
  }

  #[tokio::test(start_paused = true)]
  async fn the_wait_for_the_cancel_line_ends_once_it_is_out_or_after_five_seconds() {
    let (printed, notice) = oneshot::channel();
    drop(printed);
    assert_eq!(waited(Notice(notice)).await, 0);

    let (_stuck, notice) = oneshot::channel();
    assert_eq!(waited(Notice(notice)).await, 5);
  }
}

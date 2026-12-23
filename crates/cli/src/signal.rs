use std::io::{Write, stderr};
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

/// Cancels `cancel` on the first Ctrl-C and ends the process on the second.
#[must_use]
pub fn spawn_watcher(cancel: CancellationToken) -> Notice {
  let (printed, notice) = oneshot::channel();
  let mut printed = Some(printed);
  tokio::spawn(async move {
    let mut count = 0u32;
    loop {
      if tokio::signal::ctrl_c().await.is_err() {
        return;
      }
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

#[cfg(test)]
mod tests {
  use super::*;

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
}

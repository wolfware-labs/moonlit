//! Alone in its test binary, because SIGINT reaches the whole process.
#![cfg(unix)]

use std::time::Duration;

use moonlit::signal::spawn_watcher;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn a_ctrl_c_right_after_the_watcher_starts_cancels_the_run() {
  let cancel = CancellationToken::new();
  let _notice = spawn_watcher(cancel.clone());

  assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);

  tokio::time::timeout(Duration::from_secs(30), cancel.cancelled())
    .await
    .expect("the first Ctrl-C cancels");
}

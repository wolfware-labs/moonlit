use std::time::Duration;

/// Awaits `future` for 30 seconds at most, so a run that is stuck fails its test instead of hanging it.
pub async fn within_limit<F: Future>(future: F) -> F::Output {
  tokio::time::timeout(Duration::from_secs(30), future)
    .await
    .expect("it ends within 30 seconds")
}

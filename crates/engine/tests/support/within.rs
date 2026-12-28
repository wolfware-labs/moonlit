use std::time::Duration;

/// Awaits `future` for 30 seconds at most, so a run that is stuck fails its test instead of hanging it.
pub async fn within_limit<F: Future>(future: F) -> F::Output {
  within(Duration::from_secs(30), future).await
}

pub async fn within<F: Future>(limit: Duration, future: F) -> F::Output {
  tokio::time::timeout(limit, future)
    .await
    .unwrap_or_else(|_| panic!("timed out after {limit:?}"))
}

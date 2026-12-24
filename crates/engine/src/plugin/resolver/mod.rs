mod file;
mod http;
mod model;
pub mod oci;

use std::time::Duration;

use crate::cache::Cache;
pub use crate::plugin::resolver::model::{PluginSource, ProgressFn, ResolveError, ResolveOptions, ResolvedPlugin};

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(30);

pub async fn resolve(
  source: &PluginSource,
  opts: &ResolveOptions,
  cache: &Cache,
  progress: Option<ProgressFn<'_>>,
) -> Result<ResolvedPlugin, ResolveError> {
  match source {
    PluginSource::File(path) => file::resolve_file(path),
    PluginSource::Http(url) => http::resolve_http(url, opts, cache, progress).await,
    PluginSource::Oci(raw_ref) => oci::resolve_oci(raw_ref, opts, cache, progress).await,
  }
}

#[cfg(test)]
pub(crate) mod tests {
  use std::time::Duration;

  /// Limit on the paused clock for a lookup given short timeouts: below the production ones, so ignoring the short ones fails.
  pub(crate) const HANG_GUARD: Duration = Duration::from_secs(5);

  /// A loopback server that reads each request, sends `reply` and then stalls. It stops with the test's runtime.
  pub(crate) async fn stalling_server(reply: &'static [u8]) -> std::net::SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        tokio::spawn(async move {
          let mut request = [0; 1024];
          let _ = stream.read(&mut request).await;
          let _ = stream.write_all(reply).await;
          // Hold the connection open until the client drops it.
          let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
        });
      }
    });
    addr
  }
}

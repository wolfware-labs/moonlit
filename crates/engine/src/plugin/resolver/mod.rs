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

  /// A loopback server that accepts connections and never answers; abort the handle to close them.
  pub(crate) async fn silent_server() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let held = tokio::spawn(async move {
      let mut open = Vec::new();
      while let Ok((stream, _)) = listener.accept().await {
        open.push(stream);
      }
    });
    (addr, held)
  }
}

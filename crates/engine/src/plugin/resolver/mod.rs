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
  use std::path::Path;
  use std::time::Duration;
  use wiremock::matchers::{header, method, path};
  use wiremock::{Mock, MockServer, ResponseTemplate};

  /// The header of a request to the server of [`sign_in`] once it is signed in.
  pub(crate) const SIGNED_IN: (&str, &str) = ("Authorization", "Bearer registry-jwt");

  pub(crate) const BASIC: (&str, &str) = ("Authorization", "Basic dG9rZW46bWxwX3NlY3JldA==");

  pub(crate) fn refused_sign_in(server: &MockServer) -> String {
    format!(
      "{} asks to sign in at an address Moonlit does not trust, so no credentials were sent there",
      server.address()
    )
  }

  pub(crate) fn basic_challenge() -> ResponseTemplate {
    ResponseTemplate::new(401).insert_header("WWW-Authenticate", r#"Basic realm="registry""#)
  }

  pub(crate) async fn unused_token_server() -> MockServer {
    let server = MockServer::builder().disable_request_recording().start().await;
    Mock::given(path("/v2/token"))
      .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "token": "registry-jwt" })))
      .expect(0)
      .mount(&server)
      .await;
    server
  }

  /// The answer of a registry to a request without a token, naming the server that hands tokens out.
  pub(crate) fn challenge(token_server: &MockServer) -> ResponseTemplate {
    let realm = format!("Bearer realm=\"{}/v2/token\",service=\"registry\"", token_server.uri());
    ResponseTemplate::new(401).insert_header("WWW-Authenticate", realm.as_str())
  }

  /// Stores a token for the registry `server` in `home`.
  pub(crate) fn store_token(server: &MockServer, home: &Path) {
    let credentials = home.join(".config/moonlit/credentials.toml");
    std::fs::create_dir_all(credentials.parent().unwrap()).unwrap();
    std::fs::write(
      &credentials,
      format!("[registries.\"{}\"]\ntoken = \"mlp_secret\"\n", server.address()),
    )
    .unwrap();
  }

  /// Makes `server` exchange a token stored for it in `home` for the one in [`SIGNED_IN`].
  pub(crate) async fn sign_in(server: &MockServer, home: &Path) {
    store_token(server, home);
    Mock::given(method("GET"))
      .and(path("/v2/"))
      .respond_with(challenge(server))
      .mount(server)
      .await;
    token_exchange(wiremock::matchers::any()).mount(server).await;
  }

  pub(crate) fn token_exchange(scope: impl wiremock::Match + 'static) -> Mock {
    Mock::given(method("GET"))
      .and(path("/v2/token"))
      .and(header(BASIC.0, BASIC.1))
      .and(scope)
      .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "token": "registry-jwt" })))
  }

  /// Limit on the paused clock for a lookup given short timeouts: below the production ones, so ignoring the short ones fails.
  pub(crate) const HANG_GUARD: Duration = Duration::from_secs(5);

  pub(crate) const CUT_REPLY: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nabc";

  pub(crate) async fn closing_server(reply: &'static [u8]) -> std::net::SocketAddr {
    reply_server(reply, false).await
  }

  /// A loopback server that reads each request, sends `reply` and then stalls. It stops with the test's runtime.
  pub(crate) async fn stalling_server(reply: &'static [u8]) -> std::net::SocketAddr {
    reply_server(reply, true).await
  }

  async fn reply_server(reply: &'static [u8], stall: bool) -> std::net::SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
      while let Ok((mut stream, _)) = listener.accept().await {
        tokio::spawn(async move {
          let mut request = [0; 1024];
          let _ = stream.read(&mut request).await;
          let _ = stream.write_all(reply).await;
          if stall {
            // Hold the connection open until the client drops it.
            let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
          }
        });
      }
    });
    addr
  }
}

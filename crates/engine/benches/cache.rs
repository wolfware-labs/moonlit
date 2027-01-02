use std::hint::black_box;
use std::net::SocketAddr;
use std::path::Path;

use criterion::{BatchSize, Criterion, criterion_group};
use moonlit_engine::cache::{Cache, PluginMeta, SystemClock};
use moonlit_engine::paths::{HOME_OVERRIDE, home_dir};
use moonlit_engine::plugin::permissions::{DeclaredPermission, PermissionKind};
use moonlit_engine::plugin::publish::{OciPushClient, PluginArtifactMetadata, PublishError, publish_plugin};
use moonlit_engine::plugin::resolver::{PluginSource, ResolveError, ResolveOptions, resolve};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::runtime::Runtime;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/test_plugin.wasm");

fn digest(bytes: &[u8]) -> String {
  format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn empty_cache() -> (tempfile::TempDir, Cache) {
  let dir = tempfile::tempdir().expect("cache dir");
  let cache = Cache::with_root_and_clock(dir.path().to_path_buf(), Box::new(SystemClock));
  (dir, cache)
}

/// A registry that serves the fixture as `w/plugin:1.0.0`.
async fn registry() -> MockServer {
  let server = MockServer::builder().disable_request_recording().start().await;
  Mock::given(method("GET"))
    .and(path("/v2/"))
    .respond_with(ResponseTemplate::new(200))
    .mount(&server)
    .await;
  serve_plugin(&server, ResponseTemplate::new(200).set_body_bytes(FIXTURE)).await;
  server
}

async fn serve_plugin(server: &MockServer, layer: ResponseTemplate) {
  let config = br#"{"moonlit":{"middlewares":["echo"]}}"#;
  let (config_digest, layer_digest) = (digest(config), digest(FIXTURE));
  let manifest = serde_json::to_vec(&serde_json::json!({
    "schemaVersion": 2,
    "mediaType": "application/vnd.oci.image.manifest.v1+json",
    "config": { "mediaType": "application/vnd.wasm.config.v0+json", "digest": config_digest, "size": config.len() },
    "layers": [{ "mediaType": "application/wasm", "digest": layer_digest, "size": FIXTURE.len() }],
  }))
  .expect("manifest");
  let manifest_response = ResponseTemplate::new(200)
    .insert_header("Content-Type", "application/vnd.oci.image.manifest.v1+json")
    .insert_header("Docker-Content-Digest", digest(&manifest).as_str())
    .set_body_bytes(manifest);

  for (route, response) in [
    ("/v2/w/plugin/manifests/1.0.0".to_string(), manifest_response),
    (
      format!("/v2/w/plugin/blobs/{config_digest}"),
      ResponseTemplate::new(200).set_body_bytes(config),
    ),
    (format!("/v2/w/plugin/blobs/{layer_digest}"), layer),
  ] {
    Mock::given(method("GET"))
      .and(path(route))
      .respond_with(response)
      .mount(server)
      .await;
  }
}

fn pull_oci_plugin(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let server = rt.block_on(registry());
  let source = PluginSource::Oci(format!("{}/w/plugin:1.0.0", server.address()));
  let options = ResolveOptions::default();
  let pull = |(dir, cache): (tempfile::TempDir, Cache)| {
    let resolved = rt
      .block_on(resolve(black_box(&source), &options, &cache, None))
      .expect("pull");
    (dir, black_box(resolved))
  };
  let (_, resolved) = pull(empty_cache());
  assert!(!resolved.cached);

  c.bench_function("pull_oci_plugin", |b| {
    b.iter_batched(empty_cache, pull, BatchSize::PerIteration);
  });
}

/// A plugin that is already in the cache, which needs no HTTP client.
fn resolve_cached_plugin(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let server = rt.block_on(registry());
  rt.block_on(
    Mock::given(method("GET"))
      .and(path("/plugin.wasm"))
      .respond_with(ResponseTemplate::new(200).set_body_bytes(FIXTURE))
      .mount(&server),
  );
  let options = ResolveOptions::default();
  let (_dir, cache) = empty_cache();
  let mut group = c.benchmark_group("resolve_cached_plugin");
  for (name, source) in [
    ("http", PluginSource::Http(format!("{}/plugin.wasm", server.uri()))),
    ("oci", PluginSource::Oci(format!("{}/w/plugin:1.0.0", server.address()))),
  ] {
    let resolved = || {
      rt.block_on(resolve(black_box(&source), &options, &cache, None))
        .expect("resolve")
    };
    assert!(!resolved().cached);
    assert!(resolved().cached);
    group.bench_function(name, |b| b.iter(resolved));
  }
  group.finish();
}

/// An HTTP download into an empty cache, with the client it builds.
fn download_http_plugin(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let server = rt.block_on(async {
    let server = MockServer::builder().disable_request_recording().start().await;
    Mock::given(method("GET"))
      .and(path("/plugin.wasm"))
      .respond_with(ResponseTemplate::new(200).set_body_bytes(FIXTURE))
      .mount(&server)
      .await;
    server
  });
  let source = PluginSource::Http(format!("{}/plugin.wasm", server.uri()));
  let options = ResolveOptions::default();
  let download = |(dir, cache): (tempfile::TempDir, Cache)| {
    let resolved = rt
      .block_on(resolve(black_box(&source), &options, &cache, None))
      .expect("download");
    (dir, black_box(resolved))
  };
  let (_, resolved) = download(empty_cache());
  assert!(!resolved.cached);

  c.bench_function("download_http_plugin", |b| {
    b.iter_batched(empty_cache, download, BatchSize::PerIteration);
  });
}

fn token_challenge(server: &MockServer) -> ResponseTemplate {
  let realm = format!(r#"Bearer realm="{}/v2/token",service="registry""#, server.uri());
  ResponseTemplate::new(401).insert_header("WWW-Authenticate", realm.as_str())
}

async fn publishing_registry() -> MockServer {
  let server = MockServer::builder().disable_request_recording().start().await;
  Mock::given(method("GET"))
    .and(path("/v2/"))
    .respond_with(token_challenge(&server))
    .mount(&server)
    .await;
  Mock::given(method("GET"))
    .and(path("/v2/token"))
    .and(header("Authorization", "Basic dG9rZW46bWxwX3NlY3JldA=="))
    .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "token": "registry-jwt" })))
    .mount(&server)
    .await;

  let session = "/v2/w/plugin/blobs/uploads/session";
  for (verb, route, status, location) in [
    ("POST", "/v2/w/plugin/blobs/uploads/", 202, session),
    ("PATCH", session, 202, session),
    ("PUT", session, 201, "/v2/w/plugin/blobs/sha256:blob"),
    (
      "PUT",
      "/v2/w/plugin/manifests/0.1.0",
      201,
      "/v2/w/plugin/manifests/sha256:feed",
    ),
  ] {
    Mock::given(method(verb))
      .and(path(route))
      .and(header("Authorization", "Bearer registry-jwt"))
      .respond_with(ResponseTemplate::new(status).insert_header("Location", location))
      .mount(&server)
      .await;
  }
  server
}

fn publish_metadata() -> PluginArtifactMetadata {
  PluginArtifactMetadata {
    plugin_name: "test-plugin".to_string(),
    version: "0.1.0".to_string(),
    description: "benchmark".to_string(),
    source: Some("https://example.com/test-plugin".to_string()),
    licenses: Some("MIT".to_string()),
    middlewares: vec!["log-and-output".to_string(), "run-process".to_string()],
    sdk_version: Some("0.3.0".to_string()),
    permissions: vec![DeclaredPermission {
      kind: PermissionKind::Network,
      values: vec!["api.example.com".to_string()],
      reason: "benchmark".to_string(),
      optional: false,
    }],
  }
}

fn store_login(home: &Path, host: &str) {
  let config = home.join(".config/moonlit");
  std::fs::create_dir_all(&config).expect("config dir");
  std::fs::write(
    config.join("credentials.toml"),
    format!("[registries.\"{host}\"]\ntoken = \"mlp_secret\"\n"),
  )
  .expect("store token");
}

fn publish_oci_plugin(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let server = rt.block_on(publishing_registry());
  let host = server.address().to_string();
  let reference = format!("{host}/w/plugin:0.1.0");
  let home = tempfile::tempdir().expect("registry home");
  store_login(home.path(), &host);
  let meta = publish_metadata();
  let setup = || {
    (
      OciPushClient::with_plain_http_for(&host).expect("client"),
      FIXTURE.to_vec(),
      meta.clone(),
    )
  };
  let publish = |(client, wasm, meta): (OciPushClient, Vec<u8>, PluginArtifactMetadata)| {
    rt.block_on(publish_plugin(black_box(&reference), wasm, meta, home.path(), &client))
      .expect("publish")
  };
  assert_eq!(publish(setup()).digest, "sha256:feed");
  c.bench_function("publish_oci_plugin", |b| {
    b.iter_batched(setup, publish, BatchSize::PerIteration);
  });
}

async fn refusing_publish_registry(status: u16) -> MockServer {
  let server = MockServer::builder().disable_request_recording().start().await;
  Mock::given(method("GET"))
    .and(path("/v2/"))
    .respond_with(ResponseTemplate::new(200))
    .mount(&server)
    .await;
  Mock::given(method("POST"))
    .and(path("/v2/w/plugin/blobs/uploads/"))
    .respond_with(ResponseTemplate::new(status))
    .expect(1..)
    .mount(&server)
    .await;
  server
}

fn refuse_oci_publish(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let home = tempfile::tempdir().expect("registry home");
  let meta = publish_metadata();
  let mut group = c.benchmark_group("refuse_oci_publish");
  for (name, status) in [("forbidden", 403), ("unavailable", 500)] {
    let server = rt.block_on(refusing_publish_registry(status));
    let host = server.address().to_string();
    let reference = format!("{host}/w/plugin:0.1.0");
    let setup = || {
      (
        OciPushClient::with_plain_http_for(&host).expect("client"),
        FIXTURE.to_vec(),
        meta.clone(),
      )
    };
    let publish = |(client, wasm, meta): (OciPushClient, Vec<u8>, PluginArtifactMetadata)| {
      rt.block_on(publish_plugin(black_box(&reference), wasm, meta, home.path(), &client))
        .unwrap_err()
    };
    let err = publish(setup());
    assert!(
      matches!((status, &err), (403, PublishError::Auth(_)) | (500, PublishError::Network(_))),
      "{name}: {err:?}"
    );
    group.bench_function(name, |b| {
      b.iter_batched(setup, publish, BatchSize::PerIteration);
    });
  }
  group.finish();
}

#[derive(Clone, Copy)]
enum Refusal {
  Manifest(u16),
  Token(u16),
  LoginLayer,
  Login,
  ForbiddenWithoutTokenService,
  ForeignSignIn,
  RedirectLoop,
}

async fn refuse_token(server: &MockServer, status: u16) {
  Mock::given(method("GET"))
    .and(path("/v2/token"))
    .respond_with(ResponseTemplate::new(status))
    .expect(1..)
    .mount(server)
    .await;
}

async fn refusing_registry(refusal: Refusal) -> MockServer {
  let server = MockServer::builder().disable_request_recording().start().await;
  let response = match refusal {
    Refusal::RedirectLoop => ResponseTemplate::new(302).insert_header("Location", "/loop"),
    Refusal::Manifest(status) => {
      let body = r#"{"errors":[{"code":"ARTIFACT_LOCKED","message":"artifact is locked"}]}"#;
      ResponseTemplate::new(status).set_body_string(body)
    }
    Refusal::Token(status) => {
      refuse_token(&server, status).await;
      token_challenge(&server)
    }
    Refusal::LoginLayer | Refusal::Login => {
      store_login(&home_dir().expect("benchmark home"), &server.address().to_string());
      Mock::given(method("GET"))
        .and(path("/v2/token"))
        .and(|req: &wiremock::Request| !req.headers.contains_key("Authorization"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "token": "anonymous-jwt" })))
        .expect(1..)
        .mount(&server)
        .await;
      refuse_token(&server, 401).await;
      if matches!(refusal, Refusal::LoginLayer) {
        serve_plugin(&server, ResponseTemplate::new(403)).await;
      }
      token_challenge(&server)
    }
    Refusal::ForbiddenWithoutTokenService => {
      refuse_token(&server, 503).await;
      Mock::given(method("GET"))
        .and(path("/v2/"))
        .respond_with(token_challenge(&server))
        .mount(&server)
        .await;
      ResponseTemplate::new(403)
    }
    Refusal::ForeignSignIn => {
      let challenge = r#"Bearer realm="https://auth.example.com/token",service="registry""#;
      ResponseTemplate::new(401).insert_header("WWW-Authenticate", challenge)
    }
  };
  Mock::given(method("GET")).respond_with(response).mount(&server).await;
  server
}

fn failed_pull(
  rt: &Runtime,
  host: SocketAddr,
) -> impl Fn((tempfile::TempDir, Cache)) -> (tempfile::TempDir, ResolveError) + '_ {
  let source = PluginSource::Oci(format!("{host}/w/plugin:1.0.0"));
  let options = ResolveOptions::default();
  move |(dir, cache)| {
    let err = rt.block_on(resolve(black_box(&source), &options, &cache, None)).unwrap_err();
    (dir, black_box(err))
  }
}

fn drop_oci_download(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).expect("listen");
  let pull = failed_pull(&rt, listener.local_addr().expect("local address"));
  rt.spawn(async move {
    let mut request = [0; 4096];
    while let Ok((mut stream, _)) = listener.accept().await {
      if matches!(stream.read(&mut request).await, Ok(1..)) {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nabc").await;
      }
    }
  });
  let (_, err) = pull(empty_cache());
  assert!(matches!(err, ResolveError::Network(_)), "{err:?}");
  c.bench_function("drop_oci_download", |b| {
    b.iter_batched(empty_cache, &pull, BatchSize::PerIteration);
  });
}

fn refuse_oci_plugin(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let mut group = c.benchmark_group("refuse_oci_plugin");
  for (name, refusal) in [
    ("forbidden", Refusal::Manifest(403)),
    ("missing", Refusal::Manifest(404)),
    ("foreign_sign_in", Refusal::ForeignSignIn),
    ("token_unauthorized", Refusal::Token(401)),
    ("token_rate_limited", Refusal::Token(429)),
    ("token_unavailable", Refusal::Token(503)),
    ("forbidden_without_token_service", Refusal::ForbiddenWithoutTokenService),
    ("redirect_loop", Refusal::RedirectLoop),
    ("login_layer_refused", Refusal::LoginLayer),
    ("login_refused", Refusal::Login),
  ] {
    let server = rt.block_on(refusing_registry(refusal));
    let pull = failed_pull(&rt, *server.address());
    let (_, err) = pull(empty_cache());
    assert!(
      matches!(
        (name, &err),
        ("missing", ResolveError::NotFound(_))
          | (
            "forbidden" | "foreign_sign_in" | "token_unauthorized" | "login_layer_refused" | "login_refused",
            ResolveError::Auth(_)
          )
          | (
            "token_rate_limited" | "token_unavailable" | "forbidden_without_token_service" | "redirect_loop",
            ResolveError::Registry(_)
          )
      ),
      "{name}: {err:?}"
    );
    if matches!(refusal, Refusal::LoginLayer | Refusal::Login) {
      let message = err.to_string();
      assert!(message.contains("refused the stored login (HTTP 401)"), "{name}: {err:?}");
      if matches!(refusal, Refusal::LoginLayer) {
        assert!(message.contains(&format!("/blobs/{}", digest(FIXTURE))), "{name}: {err:?}");
      }
    }
    group.bench_function(name, |b| {
      b.iter_batched(empty_cache, &pull, BatchSize::PerIteration);
    });
  }
  group.finish();
}

fn clean_cache(c: &mut Criterion) {
  const ENTRIES: usize = 20;
  let meta = PluginMeta {
    source: "oci://reg.example.com/w/plugin:1.0.0".to_string(),
    digest: None,
    layer_digest: None,
    size: 4,
    pulled_at: 0,
    middlewares: None,
  };
  let populated_cache = || {
    let (dir, cache) = empty_cache();
    let old_layers = dir.path().join("oci").join("sha256");
    std::fs::create_dir_all(&old_layers).expect("old layers dir");
    for n in 0..ENTRIES {
      cache.store_plugin(&format!("plugin-{n}"), &meta, b"\0asm").expect("plugin");
      cache.write_ref(&format!("reg/plugin:{n}"), "sha256:abc").expect("ref");
      std::fs::write(old_layers.join(n.to_string()), b"\0asm").expect("old layer");
    }
    (dir, cache)
  };
  let clean = |(dir, cache): (tempfile::TempDir, Cache)| {
    let stats = black_box(&cache).clean().expect("clean");
    (dir, black_box(stats))
  };
  let (dir, stats) = clean(populated_cache());
  assert_eq!((stats.plugins, stats.refs), (ENTRIES, ENTRIES));
  assert!(std::fs::read_dir(dir.path()).expect("cache dir").next().is_none());

  c.bench_function("clean_cache", |b| {
    b.iter_batched(populated_cache, clean, BatchSize::PerIteration);
  });
}

criterion_group!(
  benches,
  pull_oci_plugin,
  resolve_cached_plugin,
  download_http_plugin,
  publish_oci_plugin,
  clean_cache,
  drop_oci_download,
  refuse_oci_plugin,
  refuse_oci_publish
);

fn main() {
  let home = tempfile::tempdir().expect("benchmark home");
  // SAFETY: no other thread runs yet.
  unsafe { std::env::set_var(HOME_OVERRIDE, home.path()) };
  benches();
  Criterion::default().configure_from_args().final_summary();
}

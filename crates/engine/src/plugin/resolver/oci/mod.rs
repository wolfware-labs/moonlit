pub mod auth;
pub(crate) mod client;
pub(crate) mod error_class;

use crate::cache::{Cache, PluginMeta};
use crate::plugin::resolver::oci::client::OciClient;
use crate::plugin::resolver::{ProgressFn, ResolveError, ResolveOptions, ResolvedPlugin};
use oci_client::Reference;
use oci_client::manifest::OciImageManifest;
use oci_client::secrets::RegistryAuth;
use std::path::Path;

pub const CONFIG_MEDIA_TYPE: &str = "application/vnd.wasm.config.v0+json";
const LAYER_MEDIA_TYPES: [&str; 2] = ["application/wasm", "application/vnd.wasm.content.layer.v1+wasm"];

pub async fn resolve_oci(
  raw_ref: &str,
  opts: &ResolveOptions,
  cache: &Cache,
  progress: Option<ProgressFn<'_>>,
) -> Result<ResolvedPlugin, ResolveError> {
  let home = crate::paths::home_dir().unwrap_or_default();
  resolve_with(OciClient::for_registry, &home, raw_ref, opts, cache, progress).await
}

/// Builds the client and asks the registry for the manifest. Returns the client too, which then pulls the plugin's files.
async fn fetch_manifest(
  connect: &impl Fn(&str) -> Result<OciClient, ResolveError>,
  reference: &Reference,
  auth: &RegistryAuth,
) -> Result<(OciClient, OciImageManifest, String), ResolveError> {
  let mut client = connect(reference.registry())?;
  let (manifest, digest) = client.pull_image_manifest(reference, auth).await?;
  Ok((client, manifest, digest))
}

/// `connect` gets the registry and builds a client only when the resolver needs the manifest.
async fn resolve_with(
  connect: impl Fn(&str) -> Result<OciClient, ResolveError>,
  home: &Path,
  raw_ref: &str,
  opts: &ResolveOptions,
  cache: &Cache,
  progress: Option<ProgressFn<'_>>,
) -> Result<ResolvedPlugin, ResolveError> {
  let reference: Reference = raw_ref
    .parse()
    .map_err(|e| ResolveError::InvalidReference(format!("'{raw_ref}': {e}")))?;
  let auth = auth::resolve_auth(reference.registry(), home);
  let source = format!("oci://{raw_ref}");

  let mut network = false;
  let mut fetched: Option<(OciClient, OciImageManifest, String)> = None;

  let manifest_digest: String = if let Some(pinned) = reference.digest() {
    pinned.to_string()
  } else if let Some(cached_digest) = cache.read_ref(raw_ref, opts.tag_ttl) {
    cached_digest
  } else if opts.offline {
    return Err(ResolveError::OfflineMiss(source));
  } else {
    let (client, manifest, digest) = fetch_manifest(&connect, &reference, &auth).await?;
    network = true;
    cache
      .write_ref(raw_ref, &digest)
      .map_err(|e| ResolveError::Io(e.to_string()))?;
    fetched = Some((client, manifest, digest.clone()));
    digest
  };

  let cache_key = manifest_digest.replace(':', "-");

  if cache.has_plugin(&cache_key) {
    let middlewares = cache.read_meta(&cache_key).and_then(|m| m.middlewares);
    return Ok(ResolvedPlugin {
      wasm_path: cache.plugin_wasm(&cache_key),
      source,
      digest: Some(manifest_digest),
      cached: !network,
      middlewares,
    });
  }

  if opts.offline {
    return Err(ResolveError::OfflineMiss(source));
  }

  let (client, manifest, fetched_digest) = if let Some(fetched) = fetched {
    fetched
  } else {
    fetch_manifest(&connect, &reference, &auth).await?
  };
  let manifest_digest = fetched_digest;
  let cache_key = manifest_digest.replace(':', "-");

  let layer = manifest
    .layers
    .first()
    .ok_or_else(|| ResolveError::MediaTypeMismatch("artifact has no layers".to_string()))?;
  verify_media_types(&manifest.config.media_type, &layer.media_type)?;

  let config_bytes = client.pull_blob(&reference, &manifest.config).await?;
  let middlewares = parse_middlewares(&config_bytes);

  let bytes = client.pull_blob(&reference, layer).await?;
  if let Some(report) = progress {
    report(bytes.len() as u64, Some(bytes.len() as u64));
  }
  let meta = PluginMeta {
    source: source.clone(),
    digest: Some(manifest_digest.clone()),
    layer_digest: Some(layer.digest.clone()),
    size: bytes.len() as u64,
    pulled_at: cache.now_unix(),
    middlewares: middlewares.clone(),
  };
  let wasm_path = cache
    .store_plugin(&cache_key, &meta, &bytes)
    .map_err(|e| ResolveError::Io(e.to_string()))?;

  Ok(ResolvedPlugin {
    wasm_path,
    source,
    digest: Some(manifest_digest),
    cached: false,
    middlewares,
  })
}

fn verify_media_types(config_media_type: &str, layer_media_type: &str) -> Result<(), ResolveError> {
  if config_media_type != CONFIG_MEDIA_TYPE {
    return Err(ResolveError::MediaTypeMismatch(format!(
      "config media type is '{config_media_type}', expected '{CONFIG_MEDIA_TYPE}'"
    )));
  }
  if !LAYER_MEDIA_TYPES.contains(&layer_media_type) {
    return Err(ResolveError::MediaTypeMismatch(format!(
      "layer media type is '{layer_media_type}', expected one of {LAYER_MEDIA_TYPES:?}"
    )));
  }
  Ok(())
}

#[must_use]
fn parse_middlewares(config_json: &[u8]) -> Option<Vec<String>> {
  let value: serde_json::Value = serde_json::from_slice(config_json).ok()?;
  let arr = value.get("moonlit")?.get("middlewares")?.as_array()?;
  Some(arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
}

#[cfg(test)]
pub(crate) mod tests {
  use super::error_class::ErrorClass;
  use super::*;
  use crate::cache::Clock;
  use crate::plugin::resolver::tests::{
    BASIC, HANG_GUARD, SIGNED_IN, basic_challenge, challenge, refused_sign_in, sign_in, stalling_server, store_token,
    token_exchange, unused_token_server,
  };
  use sha2::{Digest, Sha256};
  use std::sync::Arc;
  use std::sync::Mutex;
  use std::sync::atomic::{AtomicU64, Ordering};
  use std::time::Duration;
  use wiremock::matchers::{any, header, method, path};
  use wiremock::{Mock, MockBuilder, MockServer, ResponseTemplate};

  const WASM: &[u8] = b"\0asm-oci-plugin";
  const MANIFEST_MEDIA_TYPE: &str = "application/vnd.oci.image.manifest.v1+json";

  struct ManualClock(Arc<AtomicU64>);

  impl Clock for ManualClock {
    fn now_unix(&self) -> u64 {
      self.0.load(Ordering::SeqCst)
    }
  }

  struct Registry {
    _server: MockServer,
    host: String,
    manifest_digest: String,
  }

  struct Artifact {
    config_media_type: &'static str,
    layer_media_type: &'static str,
    config: Vec<u8>,
    layers: bool,
    corrupt_layer: bool,
    layer_status: u16,
  }

  impl Default for Artifact {
    fn default() -> Self {
      Self {
        config_media_type: CONFIG_MEDIA_TYPE,
        layer_media_type: "application/wasm",
        config: br#"{"moonlit":{"middlewares":["build","test"]}}"#.to_vec(),
        layers: true,
        corrupt_layer: false,
        layer_status: 200,
      }
    }
  }

  fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
  }

  async fn registry(artifact: Artifact) -> Registry {
    let server = MockServer::start().await;
    let host = server.address().to_string();
    Mock::given(method("GET"))
      .and(path("/v2/"))
      .respond_with(ResponseTemplate::new(200))
      .mount(&server)
      .await;
    let manifest_digest = mount_artifact(&server, artifact, None).await;
    Registry {
      _server: server,
      host,
      manifest_digest,
    }
  }

  async fn mount_artifact(server: &MockServer, artifact: Artifact, authorization: Option<(&str, &str)>) -> String {
    let config_digest = digest(&artifact.config);
    let layer_digest = digest(WASM);
    let layers = if artifact.layers {
      serde_json::json!([{ "mediaType": artifact.layer_media_type, "digest": layer_digest, "size": WASM.len() }])
    } else {
      serde_json::json!([])
    };
    let manifest = serde_json::to_vec(&serde_json::json!({
      "schemaVersion": 2,
      "mediaType": MANIFEST_MEDIA_TYPE,
      "config": { "mediaType": artifact.config_media_type, "digest": config_digest, "size": artifact.config.len() },
      "layers": layers,
    }))
    .unwrap();
    let manifest_digest = digest(&manifest);
    let manifest_response = ResponseTemplate::new(200)
      .insert_header("Content-Type", MANIFEST_MEDIA_TYPE)
      .insert_header("Docker-Content-Digest", manifest_digest.as_str())
      .set_body_bytes(manifest);

    let layer_body = if artifact.layer_status != 200 {
      br#"{"errors":[]}"#.to_vec()
    } else if artifact.corrupt_layer {
      b"\0asm-tampered".to_vec()
    } else {
      WASM.to_vec()
    };
    for (route, response) in [
      ("/v2/w/plugin/manifests/1.0.0".to_string(), manifest_response.clone()),
      (format!("/v2/w/plugin/manifests/{manifest_digest}"), manifest_response),
      (
        format!("/v2/w/plugin/blobs/{config_digest}"),
        ResponseTemplate::new(200).set_body_bytes(artifact.config),
      ),
      (
        format!("/v2/w/plugin/blobs/{layer_digest}"),
        ResponseTemplate::new(artifact.layer_status).set_body_bytes(layer_body),
      ),
    ] {
      let mut request = Mock::given(method("GET")).and(path(route));
      if let Some((key, value)) = authorization {
        request = request.and(header(key, value));
      }
      request.respond_with(response).mount(server).await;
    }
    manifest_digest
  }

  async fn failing_registry(status: u16, body: &str) -> (MockServer, String) {
    let server = MockServer::start().await;
    let host = server.address().to_string();
    Mock::given(method("GET"))
      .and(path("/v2/"))
      .respond_with(ResponseTemplate::new(200))
      .mount(&server)
      .await;
    Mock::given(method("GET"))
      .and(path("/v2/w/plugin/manifests/1.0.0"))
      .respond_with(ResponseTemplate::new(status).set_body_string(body))
      .mount(&server)
      .await;
    (server, host)
  }

  fn opts(offline: bool) -> ResolveOptions {
    ResolveOptions {
      offline,
      tag_ttl: Duration::from_mins(15),
    }
  }

  fn cache_at(dir: &tempfile::TempDir, now: &Arc<AtomicU64>) -> Cache {
    Cache::with_root_and_clock(dir.path().to_path_buf(), Box::new(ManualClock(Arc::clone(now))))
  }

  async fn resolve_from(
    raw_ref: &str,
    offline: bool,
    cache: &Cache,
    progress: Option<ProgressFn<'_>>,
  ) -> Result<ResolvedPlugin, ResolveError> {
    let home = tempfile::tempdir().unwrap();
    resolve_with(
      OciClient::with_plain_http_for,
      home.path(),
      raw_ref,
      &opts(offline),
      cache,
      progress,
    )
    .await
  }

  async fn pull_from(server: &MockServer, home: &Path) -> Result<Vec<u8>, ResolveError> {
    let host = server.address().to_string();
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    let resolved = resolve_with(
      OciClient::with_plain_http_for,
      home,
      &format!("{host}/w/plugin:1.0.0"),
      &opts(false),
      &cache,
      None,
    )
    .await?;
    Ok(std::fs::read(resolved.wasm_path).unwrap())
  }

  async fn assert_signed_in_pull(server: &MockServer, home: &Path, authorization: (&str, &str), unsigned: ResponseTemplate) {
    mount_artifact(server, Artifact::default(), Some(authorization)).await;
    Mock::given(method("GET")).respond_with(unsigned).mount(server).await;
    assert_eq!(pull_from(server, home).await.unwrap(), WASM);
  }

  #[tokio::test]
  async fn a_stored_token_works_with_a_basic_challenge() {
    let server = MockServer::start().await;
    let home = tempfile::tempdir().unwrap();
    store_token(&server, home.path());
    assert_signed_in_pull(&server, home.path(), BASIC, basic_challenge()).await;
  }

  fn token_refusal(status: u16) -> Mock {
    Mock::given(method("GET"))
      .and(path("/v2/token"))
      .respond_with(ResponseTemplate::new(status))
  }

  pub(crate) async fn refuse_login(server: &MockServer, home: &Path, status: u16) {
    store_token(server, home);
    token_refusal(status).expect(1..).mount(server).await;
    Mock::given(method("GET"))
      .and(path("/v2/"))
      .respond_with(challenge(server))
      .mount(server)
      .await;
  }

  #[tokio::test]
  async fn an_expired_login_still_pulls_a_public_plugin() {
    for status in [401, 429, 503] {
      let server = MockServer::start().await;
      let home = tempfile::tempdir().unwrap();
      refuse_login(&server, home.path(), status).await;
      mount_artifact(&server, Artifact::default(), None).await;
      assert_eq!(pull_from(&server, home.path()).await.unwrap(), WASM);
    }
  }

  #[tokio::test]
  async fn a_private_plugin_with_a_refused_login_is_an_auth_error() {
    let server = MockServer::start().await;
    let home = tempfile::tempdir().unwrap();
    refuse_login(&server, home.path(), 401).await;
    Mock::given(method("GET"))
      .respond_with(challenge(&server))
      .mount(&server)
      .await;
    let err = pull_from(&server, home.path()).await.unwrap_err();
    assert!(matches!(err, ResolveError::Auth(_)), "{err:?}");
  }

  const ANONYMOUS: (&str, &str) = ("Authorization", "Bearer anonymous-jwt");

  fn anonymous_token_request() -> MockBuilder {
    Mock::given(method("GET"))
      .and(path("/v2/token"))
      .and(|req: &wiremock::Request| !req.headers.contains_key("Authorization"))
  }

  /// A token service that gives a token to a request without a login. Mount it before the answer to a login.
  fn anonymous_token() -> Mock {
    anonymous_token_request()
      .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "token": "anonymous-jwt" })))
  }

  #[tokio::test]
  async fn a_public_plugin_is_pulled_without_the_login_that_the_token_service_refused() {
    for status in [400, 401, 403, 404] {
      let server = MockServer::start().await;
      let home = tempfile::tempdir().unwrap();
      store_token(&server, home.path());
      anonymous_token().expect(1).mount(&server).await;
      token_refusal(status).expect(1).mount(&server).await;
      assert_signed_in_pull(&server, home.path(), ANONYMOUS, challenge(&server)).await;
    }
  }

  #[tokio::test]
  async fn a_failed_pull_without_the_login_says_that_the_login_was_refused() {
    for (status, expected, logins) in [
      (401, ErrorClass::Auth, 2),
      (403, ErrorClass::Auth, 1),
      (404, ErrorClass::NotFound, 1),
      (503, ErrorClass::Registry, 1),
    ] {
      let server = MockServer::start().await;
      let home = tempfile::tempdir().unwrap();
      store_token(&server, home.path());
      anonymous_token().expect(1).mount(&server).await;
      token_refusal(401).expect(logins).mount(&server).await;
      Mock::given(path("/v2/"))
        .respond_with(challenge(&server))
        .mount(&server)
        .await;
      let refusal = if status == 401 {
        challenge(&server)
      } else {
        ResponseTemplate::new(status)
      };
      Mock::given(any()).respond_with(refusal).mount(&server).await;

      let err = pull_from(&server, home.path()).await.unwrap_err();
      assert_refusal(&err, expected, status, "without the login");
      let refused = format!(
        "{} refused the stored login (HTTP 401), and the pull without it failed: ",
        server.address()
      );
      assert!(err.to_string().contains(&refused), "{err:?}");
    }
  }

  #[tokio::test]
  async fn a_token_service_that_fails_is_not_asked_for_an_anonymous_token() {
    for (status, expected) in [
      (307, ErrorClass::Auth),
      (429, ErrorClass::Registry),
      (503, ErrorClass::Registry),
    ] {
      let server = MockServer::start().await;
      let home = tempfile::tempdir().unwrap();
      store_token(&server, home.path());
      anonymous_token().expect(0).mount(&server).await;
      token_refusal(status).expect(2).mount(&server).await;
      Mock::given(any()).respond_with(challenge(&server)).mount(&server).await;

      let err = pull_from(&server, home.path()).await.unwrap_err();
      assert_refusal(&err, expected, status, "token");
      assert!(!err.to_string().contains("stored login"), "{err:?}");
    }
  }

  #[tokio::test]
  async fn a_pull_without_a_stored_login_does_not_report_one() {
    let server = MockServer::start().await;
    let home = tempfile::tempdir().unwrap();
    token_refusal(401).expect(2).mount(&server).await;
    Mock::given(any()).respond_with(challenge(&server)).mount(&server).await;

    let err = pull_from(&server, home.path()).await.unwrap_err();
    assert!(
      matches!(&err, ResolveError::Auth(message) if !message.contains("stored login")),
      "{err:?}"
    );
  }

  #[tokio::test]
  async fn a_failed_anonymous_sign_in_explains_the_refused_pull() {
    for status in [429, 503] {
      let server = MockServer::start().await;
      let home = tempfile::tempdir().unwrap();
      anonymous_token_request()
        .respond_with(ResponseTemplate::new(status))
        .expect(1)
        .mount(&server)
        .await;
      refuse_login(&server, home.path(), 401).await;
      Mock::given(any())
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;

      let err = pull_from(&server, home.path()).await.unwrap_err();
      assert_refusal(&err, ErrorClass::Registry, 403, "after anonymous sign-in");
      let message = err.to_string();
      assert!(message.contains("refused the stored login (HTTP 401)"), "{err:?}");
      let cause = format!("the registry's sign-in service answered with HTTP {status}: ");
      assert!(message.contains(&cause), "{err:?}");
    }
  }

  #[tokio::test]
  async fn a_connection_dropped_during_the_anonymous_sign_in_is_a_network_error() {
    for status in [401, 403] {
      let server = MockServer::start().await;
      let home = tempfile::tempdir().unwrap();
      anonymous_token_request()
        .respond_with_err(|_: &wiremock::Request| std::io::Error::from(std::io::ErrorKind::ConnectionReset))
        .expect(1..)
        .mount(&server)
        .await;
      refuse_login(&server, home.path(), 401).await;
      Mock::given(any())
        .respond_with(ResponseTemplate::new(status))
        .mount(&server)
        .await;

      let err = pull_from(&server, home.path()).await.unwrap_err();
      assert_refusal(&err, ErrorClass::Network, status, "after anonymous sign-in");
      assert!(err.to_string().contains("refused the stored login (HTTP 401)"), "{err:?}");
    }
  }

  #[tokio::test]
  async fn a_failed_layer_download_after_anonymous_sign_in_names_the_refused_login() {
    let server = MockServer::start().await;
    let home = tempfile::tempdir().unwrap();
    anonymous_token().expect(1).mount(&server).await;
    refuse_login(&server, home.path(), 401).await;
    let artifact = Artifact {
      layer_status: 403,
      ..Artifact::default()
    };
    mount_artifact(&server, artifact, Some(ANONYMOUS)).await;
    Mock::given(method("GET"))
      .respond_with(challenge(&server))
      .mount(&server)
      .await;

    let err = pull_from(&server, home.path()).await.unwrap_err();
    assert_refusal(&err, ErrorClass::Auth, 403, "layer");
    let message = err.to_string();
    assert!(message.contains("refused the stored login (HTTP 401)"), "{err:?}");
    assert!(message.contains(&format!("/blobs/{}", digest(WASM))), "{err:?}");
  }

  #[tokio::test]
  async fn a_stored_token_is_exchanged_when_the_registry_asks_for_one() {
    let server = MockServer::start().await;
    let home = tempfile::tempdir().unwrap();
    sign_in(&server, home.path()).await;
    assert_signed_in_pull(&server, home.path(), SIGNED_IN, challenge(&server)).await;
  }

  #[tokio::test]
  async fn a_pull_only_token_works_when_the_challenge_also_names_push() {
    let server = MockServer::start().await;
    let home = tempfile::tempdir().unwrap();
    store_token(&server, home.path());
    let realm = format!(
      r#"Bearer realm="{}/v2/token",service="registry",scope="repository:w/plugin:pull,push""#,
      server.uri()
    );
    token_exchange(|req: &wiremock::Request| {
      req
        .url
        .query_pairs()
        .filter(|(key, _)| key == "scope")
        .map(|(_, scope)| scope)
        .eq(["repository:w/plugin:pull"])
    })
    .expect(1)
    .mount(&server)
    .await;
    Mock::given(method("GET"))
      .and(path("/v2/token"))
      .respond_with(ResponseTemplate::new(403))
      .mount(&server)
      .await;
    let unsigned = ResponseTemplate::new(401).insert_header("WWW-Authenticate", realm.as_str());
    assert_signed_in_pull(&server, home.path(), SIGNED_IN, unsigned).await;
  }

  #[tokio::test]
  async fn pulls_a_tag_caches_it_and_reports_progress() {
    let registry = registry(Artifact::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    let raw_ref = format!("{}/w/plugin:1.0.0", registry.host);
    let seen = Mutex::new(Vec::new());
    let report = |received: u64, total: Option<u64>| seen.lock().unwrap().push((received, total));

    let resolved = resolve_from(&raw_ref, false, &cache, Some(&report)).await.unwrap();

    assert!(!resolved.cached);
    assert_eq!(resolved.source, format!("oci://{raw_ref}"));
    assert_eq!(resolved.digest.as_deref(), Some(registry.manifest_digest.as_str()));
    assert_eq!(resolved.middlewares, Some(vec!["build".to_string(), "test".to_string()]));
    assert_eq!(std::fs::read(&resolved.wasm_path).unwrap(), WASM);
    assert_eq!(*seen.lock().unwrap(), vec![(WASM.len() as u64, Some(WASM.len() as u64))]);
    assert_eq!(
      cache.read_ref(&raw_ref, Duration::from_mins(15)),
      Some(registry.manifest_digest)
    );
    let mut folders: Vec<_> = std::fs::read_dir(dir.path())
      .unwrap()
      .map(|entry| entry.unwrap().file_name())
      .collect();
    folders.sort();
    assert_eq!(folders, ["plugins", "refs"]);
  }

  #[tokio::test]
  async fn a_fresh_tag_is_served_from_the_cache_even_offline() {
    let registry = registry(Artifact::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    let raw_ref = format!("{}/w/plugin:1.0.0", registry.host);
    resolve_from(&raw_ref, false, &cache, None).await.unwrap();

    let again = resolve_from(&raw_ref, true, &cache, None).await.unwrap();

    assert!(again.cached);
    assert_eq!(again.middlewares, Some(vec!["build".to_string(), "test".to_string()]));
  }

  #[tokio::test]
  async fn an_expired_tag_is_revalidated_against_the_registry() {
    let registry = registry(Artifact::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let now = Arc::new(AtomicU64::new(1_000));
    let cache = cache_at(&dir, &now);
    let raw_ref = format!("{}/w/plugin:1.0.0", registry.host);
    resolve_from(&raw_ref, false, &cache, None).await.unwrap();
    now.fetch_add(16 * 60, Ordering::SeqCst);

    let offline = resolve_from(&raw_ref, true, &cache, None).await.unwrap_err();
    let online = resolve_from(&raw_ref, false, &cache, None).await.unwrap();

    assert!(matches!(offline, ResolveError::OfflineMiss(_)));
    assert!(!online.cached);
    assert_eq!(online.digest, Some(registry.manifest_digest));
  }

  #[tokio::test]
  async fn a_digest_pinned_reference_skips_the_tag_lookup() {
    let registry = registry(Artifact::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    let raw_ref = format!("{}/w/plugin@{}", registry.host, registry.manifest_digest);

    let resolved = resolve_from(&raw_ref, false, &cache, None).await.unwrap();
    let cached = resolve_from(&raw_ref, true, &cache, None).await.unwrap();

    assert!(!resolved.cached);
    assert_eq!(resolved.digest, Some(registry.manifest_digest));
    assert!(cached.cached);
  }

  #[tokio::test]
  async fn offline_without_a_cached_ref_is_an_offline_miss() {
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));

    let err = resolve_from("127.0.0.1:9/w/plugin:1.0.0", true, &cache, None)
      .await
      .unwrap_err();

    assert!(
      matches!(&err, ResolveError::OfflineMiss(source) if source == "oci://127.0.0.1:9/w/plugin:1.0.0"),
      "{err:?}"
    );
  }

  #[tokio::test]
  async fn offline_with_a_cached_ref_but_no_plugin_is_an_offline_miss() {
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    let raw_ref = "127.0.0.1:9/w/plugin:1.0.0";
    cache.write_ref(raw_ref, "sha256:abc").unwrap();

    let err = resolve_from(raw_ref, true, &cache, None).await.unwrap_err();

    assert!(matches!(err, ResolveError::OfflineMiss(_)), "{err:?}");
  }

  #[tokio::test]
  async fn an_unparseable_reference_is_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));

    let err = resolve_from("::not a ref::", false, &cache, None).await.unwrap_err();

    assert!(matches!(err, ResolveError::InvalidReference(_)), "{err:?}");
  }

  async fn resolve_artifact(artifact: Artifact) -> ResolveError {
    let registry = registry(artifact).await;
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    let raw_ref = format!("{}/w/plugin:1.0.0", registry.host);
    resolve_from(&raw_ref, false, &cache, None).await.unwrap_err()
  }

  #[tokio::test]
  async fn an_artifact_without_layers_is_a_media_type_mismatch() {
    let err = resolve_artifact(Artifact {
      layers: false,
      ..Artifact::default()
    })
    .await;
    assert!(
      matches!(&err, ResolveError::MediaTypeMismatch(msg) if msg == "artifact has no layers"),
      "{err:?}"
    );
  }

  #[tokio::test]
  async fn a_foreign_config_media_type_is_rejected() {
    let err = resolve_artifact(Artifact {
      config_media_type: "application/vnd.oci.image.config.v1+json",
      ..Artifact::default()
    })
    .await;
    assert!(
      matches!(&err, ResolveError::MediaTypeMismatch(msg) if msg.starts_with("config media type is")),
      "{err:?}"
    );
  }

  #[tokio::test]
  async fn a_foreign_layer_media_type_is_rejected() {
    let err = resolve_artifact(Artifact {
      layer_media_type: "application/vnd.oci.image.layer.v1.tar+gzip",
      ..Artifact::default()
    })
    .await;
    assert!(
      matches!(&err, ResolveError::MediaTypeMismatch(msg) if msg.starts_with("layer media type is")),
      "{err:?}"
    );
  }

  #[tokio::test]
  async fn a_layer_the_registry_does_not_have_is_not_found() {
    let err = resolve_artifact(Artifact {
      layer_status: 404,
      ..Artifact::default()
    })
    .await;
    assert!(matches!(err, ResolveError::NotFound(_)), "{err:?}");
  }

  #[tokio::test]
  async fn a_layer_the_registry_refuses_is_an_auth_error() {
    let err = resolve_artifact(Artifact {
      layer_status: 403,
      ..Artifact::default()
    })
    .await;
    assert!(matches!(err, ResolveError::Auth(_)), "{err:?}");
  }

  #[tokio::test]
  async fn a_layer_refused_by_a_storage_server_is_classed_by_its_status() {
    let home = tempfile::tempdir().unwrap();
    for (status, expected) in [
      (401, ErrorClass::Auth),
      (403, ErrorClass::Auth),
      (404, ErrorClass::NotFound),
      (503, ErrorClass::Registry),
    ] {
      let server = MockServer::start().await;
      let storage = MockServer::start().await;
      Mock::given(method("GET"))
        .and(path("/v2/"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
      let location = format!("{}/layer?signature=s3cret", storage.uri());
      Mock::given(method("GET"))
        .and(path("/layer"))
        .respond_with(ResponseTemplate::new(status))
        .expect(1)
        .mount(&storage)
        .await;
      Mock::given(method("GET"))
        .and(path(format!("/v2/w/plugin/blobs/{}", digest(WASM))))
        .respond_with(ResponseTemplate::new(307).insert_header("Location", location.as_str()))
        .mount(&server)
        .await;
      mount_artifact(&server, Artifact::default(), None).await;

      let err = pull_from(&server, home.path()).await.unwrap_err();
      storage.verify().await;
      assert!(!err.to_string().contains("s3cret"), "storage URL leaked for {status}");
      assert_refusal(&err, expected, status, "storage");
    }
  }

  #[tokio::test]
  async fn a_token_service_refusal_is_classed_by_its_status() {
    for (status, expected) in [
      (400, ErrorClass::Auth),
      (401, ErrorClass::Auth),
      (403, ErrorClass::Auth),
      (404, ErrorClass::Auth),
      (429, ErrorClass::Registry),
      (503, ErrorClass::Registry),
    ] {
      let home = tempfile::tempdir().unwrap();
      let server = MockServer::start().await;
      store_token(&server, home.path());
      token_refusal(status).expect(1..).mount(&server).await;
      Mock::given(any()).respond_with(challenge(&server)).mount(&server).await;

      let err = pull_from(&server, home.path()).await.unwrap_err();
      assert_refusal(&err, expected, status, "token");
    }
  }

  #[tokio::test]
  async fn a_failed_sign_in_service_is_the_cause_of_a_refused_pull() {
    for (token, manifest, expected) in [
      (503, 404, ErrorClass::NotFound),
      (401, 403, ErrorClass::Auth),
      (403, 403, ErrorClass::Auth),
      (401, 401, ErrorClass::Auth),
      (403, 401, ErrorClass::Auth),
      (429, 403, ErrorClass::Registry),
      (503, 403, ErrorClass::Registry),
      (429, 401, ErrorClass::Registry),
      (503, 401, ErrorClass::Registry),
    ] {
      let server = MockServer::start().await;
      let home = tempfile::tempdir().unwrap();
      refuse_login(&server, home.path(), token).await;
      Mock::given(any())
        .respond_with(ResponseTemplate::new(manifest))
        .mount(&server)
        .await;

      let err = pull_from(&server, home.path()).await.unwrap_err();
      assert_refusal(&err, expected, manifest, &format!("after token HTTP {token}"));
      if let ResolveError::Auth(message) = &err {
        assert!(message.contains("/v2/w/plugin/manifests/1.0.0"), "{err:?}");
      }
      if let ResolveError::Registry(message) = &err {
        let cause = format!("the registry's sign-in service answered with HTTP {token}: ");
        assert!(message.starts_with(&cause), "{err:?}");
      }
    }
  }

  #[tokio::test]
  async fn a_registry_that_signs_in_on_another_server_is_an_auth_error() {
    let token_server = unused_token_server().await;
    let server = MockServer::start().await;
    Mock::given(any()).respond_with(challenge(&token_server)).mount(&server).await;
    let home = tempfile::tempdir().unwrap();
    store_token(&server, home.path());

    let err = pull_from(&server, home.path()).await.unwrap_err();

    token_server.verify().await;
    assert!(
      matches!(&err, ResolveError::Auth(message) if message == &refused_sign_in(&server)),
      "{err:?}"
    );
  }

  #[tokio::test]
  async fn a_tampered_layer_is_a_digest_mismatch() {
    let err = resolve_artifact(Artifact {
      corrupt_layer: true,
      ..Artifact::default()
    })
    .await;
    assert!(matches!(err, ResolveError::DigestMismatch(_)), "{err:?}");
  }

  #[tokio::test]
  async fn a_config_without_middlewares_resolves_with_none() {
    let registry = registry(Artifact {
      config: b"not json".to_vec(),
      ..Artifact::default()
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    let raw_ref = format!("{}/w/plugin:1.0.0", registry.host);

    let resolved = resolve_from(&raw_ref, false, &cache, None).await.unwrap();

    assert_eq!(resolved.middlewares, None);
  }

  #[tokio::test]
  async fn failing_to_record_the_ref_is_an_io_error() {
    let registry = registry(Artifact::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("not-a-directory");
    std::fs::write(&blocker, b"file").unwrap();
    let cache = Cache::with_root_and_clock(blocker, Box::new(ManualClock(Arc::new(AtomicU64::new(1_000)))));
    let raw_ref = format!("{}/w/plugin:1.0.0", registry.host);

    let err = resolve_from(&raw_ref, false, &cache, None).await.unwrap_err();

    assert!(matches!(err, ResolveError::Io(_)), "{err:?}");
  }

  #[tokio::test]
  async fn failing_to_store_the_plugin_is_an_io_error() {
    let registry = registry(Artifact::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    std::fs::write(dir.path().join("plugins"), b"file").unwrap();
    let raw_ref = format!("{}/w/plugin:1.0.0", registry.host);

    let err = resolve_from(&raw_ref, false, &cache, None).await.unwrap_err();

    assert!(matches!(err, ResolveError::Io(_)), "{err:?}");
    assert_eq!(
      cache.read_ref(&raw_ref, Duration::from_mins(15)),
      Some(registry.manifest_digest)
    );
  }

  async fn failing_resolve(status: u16, body: &str) -> ResolveError {
    let (_server, host) = failing_registry(status, body).await;
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    let raw_ref = format!("{host}/w/plugin:1.0.0");
    resolve_from(&raw_ref, false, &cache, None).await.unwrap_err()
  }

  fn assert_refusal(err: &ResolveError, expected: ErrorClass, status: u16, body: &str) {
    assert!(
      matches!(
        (expected, err),
        (ErrorClass::Auth, ResolveError::Auth(_))
          | (ErrorClass::Network, ResolveError::Network(_))
          | (ErrorClass::NotFound, ResolveError::NotFound(_))
          | (ErrorClass::Registry, ResolveError::Registry(_))
      ),
      "{status} {body}: expected {expected:?}, got {err:?}"
    );
  }

  #[tokio::test]
  async fn a_refused_manifest_is_classed_by_its_status_and_error_codes() {
    let locked = r#"{"errors":[{"code":"ARTIFACT_LOCKED","message":"artifact is locked"}]}"#;
    let missing_blob = r#"{"errors":[{"code":"BLOB_UNKNOWN","message":"blob unknown"}]}"#;
    let missing_manifest = r#"{"errors":[{"code":"MANIFEST_UNKNOWN","message":"manifest unknown"}]}"#;
    let denied = r#"{"errors":[{"code":"DENIED","message":"requested access to the resource is denied"}]}"#;
    let unauthorized = r#"{"errors":[{"code":"UNAUTHORIZED","message":"authentication required"}]}"#;
    let limited = r#"{"errors":[{"code":"TOOMANYREQUESTS","message":"slow down"}]}"#;
    let unsupported = r#"{"errors":[{"code":"UNSUPPORTED","message":"unsupported"}]}"#;
    let empty = r#"{"errors":[]}"#;
    for (status, body, expected) in [
      (400, missing_manifest, ErrorClass::NotFound),
      (400, denied, ErrorClass::Auth),
      (400, unauthorized, ErrorClass::Auth),
      (401, "", ErrorClass::Auth),
      (401, locked, ErrorClass::Auth),
      (403, "forbidden", ErrorClass::Auth),
      (403, locked, ErrorClass::Auth),
      (403, missing_blob, ErrorClass::Auth),
      (403, limited, ErrorClass::Auth),
      (403, empty, ErrorClass::Auth),
      (404, "gone", ErrorClass::NotFound),
      (404, locked, ErrorClass::NotFound),
      (404, unsupported, ErrorClass::NotFound),
      (404, empty, ErrorClass::NotFound),
      (404, denied, ErrorClass::Auth),
      (409, locked, ErrorClass::Registry),
      (429, limited, ErrorClass::Registry),
      (500, "boom", ErrorClass::Registry),
      (503, "boom", ErrorClass::Registry),
    ] {
      let err = failing_resolve(status, body).await;
      assert_refusal(&err, expected, status, body);
    }
  }

  #[test]
  fn verify_media_types_accepts_both_wasm_layer_types() {
    assert!(verify_media_types(CONFIG_MEDIA_TYPE, "application/wasm").is_ok());
    assert!(verify_media_types(CONFIG_MEDIA_TYPE, "application/vnd.wasm.content.layer.v1+wasm").is_ok());
  }

  #[test]
  fn parse_middlewares_skips_non_string_entries() {
    let parsed = parse_middlewares(br#"{"moonlit":{"middlewares":["a",1,"b"]}}"#);
    assert_eq!(parsed, Some(vec!["a".to_string(), "b".to_string()]));
    assert_eq!(parse_middlewares(br#"{"moonlit":{}}"#), None);
  }

  #[tokio::test]
  async fn only_a_pull_needs_a_client() {
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    let home = tempfile::tempdir().unwrap();
    let cached = format!("sha256:{}", "a".repeat(64));
    let missing = format!("reg.example.com/w/plugin@sha256:{}", "b".repeat(64));
    let tagged = "reg.example.com/w/plugin:1.0.0";
    let resolve = |raw_ref: String, offline: bool| {
      let (cache, home) = (&cache, home.path());
      async move {
        let connect = |registry: &str| Err(ResolveError::Network(format!("no client for {registry}")));
        resolve_with(connect, home, &raw_ref, &opts(offline), cache, None).await
      }
    };

    for raw_ref in [tagged, &missing] {
      let err = resolve(raw_ref.to_string(), true).await.unwrap_err();
      assert!(matches!(err, ResolveError::OfflineMiss(_)), "{raw_ref}: {err:?}");
      let err = resolve(raw_ref.to_string(), false).await.unwrap_err();
      assert!(
        matches!(&err, ResolveError::Network(m) if m == "no client for reg.example.com"),
        "{raw_ref}: {err:?}"
      );
    }
    let err = resolve("not a reference".to_string(), false).await.unwrap_err();
    assert!(matches!(err, ResolveError::InvalidReference(_)), "{err:?}");

    let meta = PluginMeta {
      source: format!("oci://{tagged}"),
      digest: Some(cached.clone()),
      layer_digest: None,
      size: WASM.len() as u64,
      pulled_at: cache.now_unix(),
      middlewares: None,
    };
    cache.store_plugin(&cached.replace(':', "-"), &meta, WASM).unwrap();
    cache.write_ref(tagged, &cached).unwrap();
    for raw_ref in [tagged.to_string(), format!("reg.example.com/w/plugin@{cached}")] {
      assert!(resolve(raw_ref, false).await.unwrap().cached);
    }
  }

  #[test]
  fn the_production_client_is_constructible() {
    assert!(OciClient::for_registry("registry.moonlit.rs").is_ok());
  }

  #[tokio::test(start_paused = true)]
  async fn a_registry_that_accepts_and_never_answers_is_a_network_error() {
    let addr = stalling_server(b"").await;
    let host = addr.to_string();
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_at(&dir, &Arc::new(AtomicU64::new(1_000)));
    let home = tempfile::tempdir().unwrap();
    let connect = |registry: &str| {
      OciClient::with_plain_http_and_timeouts(registry, Duration::from_millis(200), Duration::from_millis(200))
    };

    let result = tokio::time::timeout(
      HANG_GUARD,
      resolve_with(
        connect,
        home.path(),
        &format!("{host}/w/plugin:1.0.0"),
        &opts(false),
        &cache,
        None,
      ),
    )
    .await;

    let err = result.expect("resolve returned before the outer timeout").unwrap_err();
    assert!(matches!(err, ResolveError::Network(_)), "{err:?}");
  }
}

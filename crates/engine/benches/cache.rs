use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use moonlit_engine::cache::{Cache, PluginMeta, SystemClock};
use moonlit_engine::plugin::resolver::{PluginSource, ResolveOptions, resolve};
use sha2::{Digest, Sha256};
use tokio::runtime::Runtime;
use wiremock::matchers::{method, path};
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

  let server = MockServer::builder().disable_request_recording().start().await;
  for (route, response) in [
    ("/v2/".to_string(), ResponseTemplate::new(200)),
    ("/v2/w/plugin/manifests/1.0.0".to_string(), manifest_response),
    (
      format!("/v2/w/plugin/blobs/{config_digest}"),
      ResponseTemplate::new(200).set_body_bytes(config),
    ),
    (
      format!("/v2/w/plugin/blobs/{layer_digest}"),
      ResponseTemplate::new(200).set_body_bytes(FIXTURE),
    ),
  ] {
    Mock::given(method("GET"))
      .and(path(route))
      .respond_with(response)
      .mount(&server)
      .await;
  }
  server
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

criterion_group!(benches, pull_oci_plugin, clean_cache);
criterion_main!(benches);

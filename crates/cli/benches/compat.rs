use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use moonlit::compat::{Suggestion, render, suggestions};
use moonlit_engine::pipeline::IncompatiblePlugin;
use moonlit_engine::plugin::world::{PLUGIN_WORLD, UNKNOWN_WORLD, contract_version};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Three incompatible plugins on one loopback registry that knows no version of them: one client, six lookups.
fn suggest_for_three_plugins(c: &mut Criterion) {
  let runtime = tokio::runtime::Runtime::new().expect("runtime");
  let server = runtime.block_on(async {
    let server = MockServer::builder().disable_request_recording().start().await;
    Mock::given(method("POST"))
      .and(path("/graphql"))
      .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "data": { "package": { "versions": [] } } })))
      .mount(&server)
      .await;
    server
  });
  let plugins: Vec<IncompatiblePlugin> = ["a", "b", "c"]
    .iter()
    .map(|name| incompatible(server.address(), name))
    .collect();
  let answers = runtime.block_on(suggestions(&plugins, false));
  assert!(answers.len() == 3 && answers.iter().all(|(_, answer)| *answer == Suggestion::NoneCompatible));

  c.bench_function("suggestions/three_plugins_on_one_host", |b| {
    b.iter(|| runtime.block_on(suggestions(black_box(&plugins), false)));
  });
}

/// One incompatible plugin whose newest version is on another contract, so the lookup reads two answers.
fn suggest_an_older_version(c: &mut Criterion) {
  let runtime = tokio::runtime::Runtime::new().expect("runtime");
  let server = runtime.block_on(async {
    let server = MockServer::builder().disable_request_recording().start().await;
    let summary = |version| serde_json::json!({ "version": version, "yanked": false, "status": "VERIFIED" });
    mount(
      &server,
      "package(org",
      serde_json::json!({ "package": { "versions": [summary("1.2.0"), summary("1.1.0")] } }),
    )
    .await;
    for (version, world) in [("1.2.0", "moonlit:plugin@99.0.0"), ("1.1.0", PLUGIN_WORLD)] {
      let detail = serde_json::json!({ "version": version, "worldVersion": world, "status": "VERIFIED", "middlewares": [] });
      mount(
        &server,
        &format!("\"version\":\"{version}\""),
        serde_json::json!({ "packageVersion": detail }),
      )
      .await;
    }
    server
  });
  let plugins = [incompatible(server.address(), "a")];
  let answers = runtime.block_on(suggestions(&plugins, false));
  assert!(matches!(&answers[0].1, Suggestion::Version { version, major: false, .. } if version == "1.1.0"));

  c.bench_function("suggestions/older_version_on_a_supported_contract", |b| {
    b.iter(|| runtime.block_on(suggestions(black_box(&plugins), false)));
  });
}

async fn mount(server: &MockServer, marker: &str, data: serde_json::Value) {
  Mock::given(method("POST"))
    .and(path("/graphql"))
    .and(body_string_contains(marker))
    .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "data": data })))
    .mount(server)
    .await;
}

fn incompatible(host: impl std::fmt::Display, name: &str) -> IncompatiblePlugin {
  IncompatiblePlugin {
    name: name.to_string(),
    url: format!("oci://{host}/acme/{name}:1.0.0"),
    plugin_world: Some("moonlit:plugin@0.3.0".to_string()),
    engine_world: PLUGIN_WORLD.to_string(),
  }
}

fn render_contract(c: &mut Criterion) {
  let mut next = contract_version(PLUGIN_WORLD).expect("engine contract version");
  next.patch += 1;
  let newer = format!("moonlit:plugin@{next}");
  for (name, world, upgrade) in [
    ("render/newer_patch", Some(newer.as_str()), true),
    ("render/older_contract", Some("moonlit:plugin@0.3.0"), false),
    ("render/unknown", None, false),
  ] {
    let plugin = IncompatiblePlugin {
      name: "p".to_string(),
      url: "file:///p.wasm".to_string(),
      plugin_world: world.map(str::to_string),
      engine_world: PLUGIN_WORLD.to_string(),
    };
    let entries = [(plugin, Suggestion::NotFromRegistry)];
    let render_one = || render(black_box(&entries));
    let text = render_one();
    assert!(text.contains(world.unwrap_or(UNKNOWN_WORLD)), "{text}");
    assert_eq!(text.contains("upgrade the CLI"), upgrade, "{text}");
    assert_eq!(text.contains("rebuild"), !upgrade, "{text}");

    c.bench_function(name, |b| b.iter(render_one));
  }
}

fn render_no_registry_client(c: &mut Criterion) {
  let cause = std::io::Error::other("No CA certificates were loaded from the system");
  let text = moonlit_engine::https::unavailable(&cause);
  let entries = [(
    incompatible("registry.example.com", "p"),
    Suggestion::NoRegistryClient { text },
  )];
  let render_one = || render(black_box(&entries));
  let output = render_one();
  assert!(
    output.contains("ca-certificates") && output.contains("SSL_CERT_FILE"),
    "{output}"
  );

  c.bench_function("render/no_registry_client", |b| b.iter(render_one));
}

criterion_group!(
  benches,
  suggest_for_three_plugins,
  suggest_an_older_version,
  render_contract,
  render_no_registry_client
);
criterion_main!(benches);

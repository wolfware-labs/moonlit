use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use moonlit::compat::{Suggestion, suggestions};
use moonlit_engine::pipeline::IncompatiblePlugin;
use wiremock::matchers::{method, path};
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
    .map(|name| IncompatiblePlugin {
      name: (*name).to_string(),
      url: format!("oci://{}/acme/{name}:1.0.0", server.address()),
      plugin_world: Some("moonlit:plugin@0.3.0".to_string()),
      engine_world: "moonlit:plugin@0.4.0".to_string(),
    })
    .collect();
  let answers = runtime.block_on(suggestions(&plugins, false));
  assert!(answers.len() == 3 && answers.iter().all(|(_, answer)| *answer == Suggestion::NoneCompatible));

  c.bench_function("suggestions/three_plugins_on_one_host", |b| {
    b.iter(|| runtime.block_on(suggestions(black_box(&plugins), false)));
  });
}

criterion_group!(benches, suggest_for_three_plugins);
criterion_main!(benches);

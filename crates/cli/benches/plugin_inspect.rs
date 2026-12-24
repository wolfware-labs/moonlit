#[path = "../tests/support/isolated.rs"]
mod isolated;

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/fixtures/pdk_sample.wasm");

fn plugin_inspect(c: &mut Criterion) {
  let (mut command, _dirs) = isolated::moonlit_process();
  command.args(["--output", "json", "plugin", "inspect", FIXTURE]);

  c.bench_function("plugin_inspect", |b| {
    b.iter(|| {
      let output = command.output().expect("run plugin inspect");
      assert!(output.status.success(), "plugin inspect exited with {}", output.status);
      let metadata: serde_json::Value = serde_json::from_slice(black_box(&output.stdout)).expect("plugin inspect JSON");
      assert_eq!(metadata["name"], "pdk-sample");
      let middlewares = metadata["middlewares"].as_array().expect("middleware list");
      assert!(
        middlewares.iter().any(|middleware| middleware["name"] == "echo"),
        "missing echo middleware"
      );
    });
  });
}

criterion_group!(benches, plugin_inspect);
criterion_main!(benches);

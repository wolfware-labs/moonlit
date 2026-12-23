#[path = "../src/commands/run/error_line.rs"]
mod error_line;

use criterion::{Criterion, criterion_group, criterion_main};
use moonlit_engine::pipeline::PipelineError;
use moonlit_engine::pipeline::config::parse_config;
use std::hint::black_box;

fn write_json_error(c: &mut Criterion) {
  let yaml = "plugins: [{name: tp, url: file://tp.wasm}]\nstages:\n  build:\n    - run: tp.go\n      condition: [false]\n";
  let error = PipelineError::Config(parse_config(yaml, "release.yml").expect_err("invalid condition"));
  c.bench_function("write_json_error", |b| {
    b.iter(|| {
      let mut out = Vec::new();
      error_line::write_json_error(&mut out, black_box(&error), error.exit_code(), None).expect("write JSON error");
      out
    });
  });
}

criterion_group!(benches, write_json_error);
criterion_main!(benches);

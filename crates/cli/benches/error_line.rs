#[path = "../src/commands/run/error_line.rs"]
mod error_line;
#[cfg(target_os = "linux")]
#[path = "../tests/support/isolated.rs"]
mod isolated;

use criterion::{Criterion, criterion_group, criterion_main};
use moonlit_engine::pipeline::PipelineError;
use moonlit_engine::pipeline::config::parse_config;
use std::hint::black_box;

const INVALID_CONDITION: &str =
  "plugins: [{name: tp, url: file://tp.wasm}]\nstages:\n  build:\n    - run: tp.go\n      condition: [false]\n";

fn write_json_error(c: &mut Criterion) {
  let error = PipelineError::Config(parse_config(INVALID_CONDITION, "release.yml").expect_err("invalid condition"));
  c.bench_function("write_json_error", |b| {
    b.iter(|| {
      let mut out = Vec::new();
      error_line::write_json_error(&mut out, black_box(&error), error.exit_code(), None).expect("write JSON error");
      out
    });
  });
}

#[cfg(target_os = "linux")]
fn run_with_failed_json_write(c: &mut Criterion) {
  let (mut command, dir) = isolated::moonlit_process();
  let file = dir.path().join("release.yml");
  std::fs::write(&file, INVALID_CONDITION).expect("write release file");
  let full = std::fs::OpenOptions::new()
    .write(true)
    .open("/dev/full")
    .expect("open /dev/full");
  command.args(["run", "--output", "json", "-f"]).arg(file).stdout(full);
  let mut run = || command.status().expect("run moonlit").code();
  assert_eq!(run(), Some(2));
  c.bench_function("run_with_failed_json_write", |b| b.iter(&mut run));
}

#[cfg(target_os = "linux")]
criterion_group!(benches, write_json_error, run_with_failed_json_write);
#[cfg(not(target_os = "linux"))]
criterion_group!(benches, write_json_error);
criterion_main!(benches);

#[path = "../tests/support/isolated.rs"]
mod isolated;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};

fn plugin_new(c: &mut Criterion) {
  c.bench_function("plugin_new", |b| {
    b.iter_batched_ref(
      isolated::moonlit_process,
      |(command, dir)| {
        let output = command
          .current_dir(dir.path())
          .args(["plugin", "new", "my-plugin", "--namespace", "acme"])
          .output()
          .expect("run moonlit plugin new");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(dir.path().join("my-plugin/Cargo.toml").is_file());
      },
      BatchSize::PerIteration,
    );
  });
}

criterion_group!(benches, plugin_new);
criterion_main!(benches);

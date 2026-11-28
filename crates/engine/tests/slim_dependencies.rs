use std::collections::BTreeSet;
use std::process::Command;

const RUNTIME_ONLY: [&str; 8] = [
  "wasmtime",
  "wasmtime-wasi",
  "wasmtime-wasi-http",
  "rhai",
  "oci-client",
  "serde_yaml_ng",
  "serde",
  "dirs",
];

fn slim_dependency_names() -> BTreeSet<String> {
  let output = Command::new(env!("CARGO"))
    .current_dir(env!("CARGO_MANIFEST_DIR"))
    .args([
      "tree",
      "--locked",
      "-p",
      "moonlit-engine",
      "--no-default-features",
      "-e",
      "normal",
      "--prefix",
      "none",
      "--format",
      "{p}",
    ])
    .output()
    .expect("cargo runs");
  assert!(
    output.status.success(),
    "cargo tree failed: {}",
    String::from_utf8_lossy(&output.stderr)
  );
  String::from_utf8(output.stdout)
    .expect("cargo tree prints UTF-8")
    .lines()
    .filter_map(|line| line.split_whitespace().next())
    .map(str::to_owned)
    .collect()
}

#[test]
fn without_the_runtime_feature_the_engine_links_no_plugin_runtime() {
  let names = slim_dependency_names();
  assert!(
    names.contains("moonlit-engine"),
    "cargo tree did not list the engine: {names:?}"
  );
  assert!(
    names.contains("saphyr-parser"),
    "cargo tree did not list the YAML parser: {names:?}"
  );
  let linked: Vec<&str> = RUNTIME_ONLY.into_iter().filter(|name| names.contains(*name)).collect();
  assert!(
    linked.is_empty(),
    "moonlit-engine --no-default-features still depends on {linked:?}"
  );
}

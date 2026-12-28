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

const DIRECT: [&str; 5] = ["humantime", "indexmap", "miette", "saphyr-parser", "thiserror"];

fn slim_dependency_names(extra: &[&str]) -> BTreeSet<String> {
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
    .args(extra)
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
  let names = slim_dependency_names(&[]);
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

#[test]
fn without_the_runtime_feature_the_engine_depends_only_on_the_config_crates() {
  let mut direct = slim_dependency_names(&["--depth", "1"]);
  assert!(
    direct.remove("moonlit-engine"),
    "cargo tree did not list the engine: {direct:?}"
  );
  let expected: BTreeSet<String> = DIRECT.into_iter().map(str::to_owned).collect();
  assert_eq!(
    direct, expected,
    "moonlit-engine --no-default-features has other direct dependencies than the config parser's"
  );
}

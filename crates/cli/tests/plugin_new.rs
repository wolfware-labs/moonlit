#[path = "support/isolated.rs"]
mod isolated;

use assert_cmd::Command;

/// Absolute path to the in-repo PDK, so the scaffold builds without a published crate.
fn pdk_path() -> String {
  concat!(env!("CARGO_MANIFEST_DIR"), "/../pdk").to_string()
}

#[test]
fn new_scaffolds_a_buildable_plugin() {
  let dir = tempfile::tempdir().unwrap();
  // Non-TTY (assert_cmd pipes stdin): must not prompt, must apply defaults.
  isolated::moonlit()
    .current_dir(dir.path())
    .args(["plugin", "new", "my-plugin", "--pdk-path", &pdk_path(), "--namespace", "acme"])
    .assert()
    .success();

  let root = dir.path().join("my-plugin");
  assert!(root.join("Cargo.toml").is_file());
  assert!(root.join("src/lib.rs").is_file());
  assert!(root.join("moonlit-plugin.toml").is_file());
  assert!(root.join("README.md").is_file());

  let plugin_toml = std::fs::read_to_string(root.join("moonlit-plugin.toml")).unwrap();
  assert!(plugin_toml.contains("namespace = \"acme\""));
  assert!(plugin_toml.contains("license = \"MIT OR Apache-2.0\""));

  // Buildability proof: the generated crate's native unit test compiles and passes.
  Command::new("cargo").current_dir(&root).args(["test"]).assert().success();
}

#[test]
fn new_uses_the_selected_execute_signature() {
  let generate = |extra: &[&str]| {
    let dir = tempfile::tempdir().unwrap();
    isolated::moonlit()
      .current_dir(dir.path())
      .args(["plugin", "new", "greet-plugin", "--namespace", "acme"])
      .args(extra)
      .assert()
      .success();

    let root = dir.path().join("greet-plugin");
    let source = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    let manifest: toml::Table = std::fs::read_to_string(root.join("Cargo.toml")).unwrap().parse().unwrap();
    (source, manifest)
  };
  let (local, local_manifest) = generate(&["--pdk-path", &pdk_path()]);
  let (registry, registry_manifest) = generate(&[]);
  assert_eq!(
    local_manifest["dependencies"]["moonlit-pdk"]["path"].as_str(),
    Some(pdk_path().as_str())
  );
  assert_eq!(registry_manifest["dependencies"]["moonlit-pdk"].as_str(), Some("0.1.0"));
  assert_eq!(local, registry);
  assert!(local.contains("name: \"greet-plugin\""));
  for token in [
    "{name}",
    "{namespace}",
    "{description}",
    "{license}",
    "{pdk_dep}",
    "{artifact}",
  ] {
    assert!(!local.contains(token), "unresolved token {token}");
  }
  assert!(local.contains("Result<Self::Output, MiddlewareError>"));
  assert!(local.contains("Ok(GreetOutput {"));
}

#[test]
fn new_rejects_an_invalid_name() {
  let dir = tempfile::tempdir().unwrap();
  isolated::moonlit()
    .current_dir(dir.path())
    .args(["plugin", "new", "2bad", "--pdk-path", &pdk_path()])
    .assert()
    .code(2);
}

#[test]
fn new_refuses_to_overwrite_existing_dir() {
  let dir = tempfile::tempdir().unwrap();
  std::fs::create_dir(dir.path().join("taken")).unwrap();
  isolated::moonlit()
    .current_dir(dir.path())
    .args(["plugin", "new", "taken", "--pdk-path", &pdk_path()])
    .assert()
    .code(2);
}

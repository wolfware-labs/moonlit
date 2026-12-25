#[path = "support/isolated.rs"]
mod isolated;

use predicates::prelude::PredicateBooleanExt;
use predicates::str::contains;

#[test]
fn missing_file_errors_with_hint() {
  isolated::moonlit()
    .args([
      "plugin",
      "publish",
      "oci://reg.example.com/w/x:1",
      "--file",
      "/nonexistent/plugin.wasm",
    ])
    .assert()
    .code(2)
    .stderr(contains("no built component").and(contains("moonlit plugin build")));
}

#[test]
fn core_module_is_rejected() {
  // Smallest valid core module (magic + version 1): not a component.
  let tmp = tempfile::tempdir().unwrap();
  let path = tmp.path().join("core.wasm");
  std::fs::write(&path, [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]).unwrap();
  isolated::moonlit()
    .args(["plugin", "publish", "oci://reg.example.com/w/x:1", "--file"])
    .arg(&path)
    .assert()
    .code(2)
    .stderr(contains("core wasm module"));
}

#[test]
fn component_for_another_contract_is_rejected_before_pushing() {
  // Nothing listens on port 1: a push that was attempted would exit 3.
  let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/fixtures/test_plugin_v0_3.wasm");
  isolated::moonlit()
    .args(["plugin", "publish", "oci://127.0.0.1:1/acme/old:1.0.0", "--file", fixture])
    .assert()
    .code(2)
    .stderr(contains(
      "built for moonlit:plugin@0.3.0, this CLI supports moonlit:plugin@0.4.0",
    ));
}

#![allow(dead_code, reason = "each test binary uses only some of these helpers")]

use std::path::{Path, PathBuf};

/// Resolves the engine's fixture folder even when the test names a missing component.
pub fn fixture(name: &str) -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("../engine/tests/fixtures")
    .canonicalize()
    .expect("the engine's fixtures folder exists")
    .join(name)
}

pub fn fixture_bytes(name: &str) -> Vec<u8> {
  std::fs::read(fixture(name)).expect("fixture exists")
}

pub fn plugin_with_newer_contract() -> Vec<u8> {
  let mut bytes = fixture_bytes("test_plugin.wasm");
  let mut replaced = false;
  for start in 0..bytes.len() {
    if bytes[start..].starts_with(b"@0.4.0") {
      bytes[start..start + b"@0.4.0".len()].copy_from_slice(b"@0.4.1");
      replaced = true;
    }
  }
  assert!(replaced, "test_plugin.wasm should import the 0.4.0 contract");
  bytes
}

pub fn fixture_url(name: &str) -> String {
  format!("file://{}", fixture(name).display())
}

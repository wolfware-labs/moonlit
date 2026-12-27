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

pub fn fixture_url(name: &str) -> String {
  format!("file://{}", fixture(name).display())
}

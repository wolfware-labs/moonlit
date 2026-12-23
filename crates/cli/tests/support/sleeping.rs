use super::fixtures::fixture_url;
use std::path::PathBuf;
use tempfile::TempDir;

pub fn sleeping_release(name: &str) -> (TempDir, PathBuf) {
  let dir = tempfile::tempdir().unwrap();
  let release = dir.path().join("release.yml");
  std::fs::write(
    &release,
    format!(
      "name: {name}\nplugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.sleep\n      config:\n        ms: '600000'\n",
      fixture_url("test_plugin.wasm")
    ),
  )
  .unwrap();
  (dir, release)
}

pub fn interrupt(id: u32) {
  let pid = libc::pid_t::try_from(id).unwrap();
  assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
}

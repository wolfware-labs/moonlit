#[path = "support/isolated.rs"]
mod isolated;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use tempfile::tempdir;

fn fixture_wasm_url() -> String {
  let p = Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("../engine/tests/fixtures/test_plugin.wasm")
    .canonicalize()
    .expect("fixture wasm exists");
  format!("file://{}", p.display())
}

fn write_release(dir: &Path, middleware: &str) {
  let yaml = format!(
    "name: demo\nplugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.{middleware}\n",
    fixture_wasm_url()
  );
  fs::write(dir.join("release.yml"), yaml).unwrap();
}

#[test]
fn successful_run_exits_zero() {
  let dir = tempdir().unwrap();
  write_release(dir.path(), "log-and-output");
  isolated::moonlit()
    .args(["run", "--output", "plain", "-f"])
    .arg(dir.path().join("release.yml"))
    .assert()
    .success();
}

fn write_invalid_condition(dir: &Path) -> PathBuf {
  write_release(dir, "log-and-output");
  let file = dir.join("release.yml");
  let mut release = fs::OpenOptions::new().append(true).open(&file).unwrap();
  writeln!(release, "      condition: [false]").unwrap();
  file
}

#[test]
fn a_condition_of_the_wrong_shape_exits_two() {
  let dir = tempdir().unwrap();
  isolated::moonlit()
    .args(["run", "--output", "plain", "-f"])
    .arg(write_invalid_condition(dir.path()))
    .assert()
    .code(2)
    .stderr(predicates::str::contains(
      "Key 'condition' expects an expression, but has a sequence.",
    ));
}

#[test]
fn a_json_error_carries_its_code() {
  let dir = tempdir().unwrap();
  for (file, code) in [
    (write_invalid_condition(dir.path()), "moonlit::config::wrong_shape"),
    (dir.path().join("missing.yml"), "moonlit::pipeline::manifest"),
  ] {
    let output = isolated::moonlit()
      .args(["run", "--output", "json", "-f"])
      .arg(file)
      .assert()
      .code(2);
    let stdout = std::str::from_utf8(&output.get_output().stdout).unwrap();
    let error = stdout
      .lines()
      .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
      .find(|event| event["type"] == "error")
      .expect("JSON error line");
    assert_eq!(error["exit_code"], 2);
    assert_eq!(error["code"], code);
  }
}

#[cfg(target_os = "linux")]
#[test]
fn a_json_error_that_cannot_be_written_keeps_its_exit_code() {
  let dir = tempdir().unwrap();
  let full = fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
  let (mut command, _dirs) = isolated::moonlit_process();
  let status = command
    .args(["run", "--output", "json", "-f"])
    .arg(write_invalid_condition(dir.path()))
    .stdout(full)
    .status()
    .unwrap();
  assert_eq!(status.code(), Some(2));
}

#[test]
fn failing_step_exits_four() {
  let dir = tempdir().unwrap();
  write_release(dir.path(), "fail");
  isolated::moonlit()
    .args(["run", "--output", "plain", "-f"])
    .arg(dir.path().join("release.yml"))
    .assert()
    .code(4);
}

#[test]
fn unknown_middleware_exits_two() {
  let dir = tempdir().unwrap();
  write_release(dir.path(), "does-not-exist");
  isolated::moonlit()
    .args(["run", "--output", "plain", "-f"])
    .arg(dir.path().join("release.yml"))
    .assert()
    .code(2);
}

#[test]
fn validate_of_good_pipeline_exits_zero() {
  let dir = tempdir().unwrap();
  write_release(dir.path(), "log-and-output");
  isolated::moonlit()
    .args(["validate", "-f"])
    .arg(dir.path().join("release.yml"))
    .assert()
    .success();
}

#[test]
fn json_mode_emits_finished_event() {
  let dir = tempdir().unwrap();
  write_release(dir.path(), "log-and-output");
  let out = isolated::moonlit()
    .args(["run", "--output", "json", "-f"])
    .arg(dir.path().join("release.yml"))
    .assert()
    .success();
  let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
  assert!(
    stdout.lines().any(|l| l.contains(r#""type":"pipeline_finished"#)),
    "expected a pipeline_finished json line; stdout:\n{stdout}"
  );
}

/// Diagnostics must name the file that was actually read. The source label was hardcoded to
/// `release.yml`, so a pipeline in `release.yaml` reported errors against a filename the user
/// does not have — and `release.yaml` only became a routine default recently.
#[test]
fn diagnostics_name_the_file_that_was_actually_read() {
  let dir = tempdir().unwrap();
  fs::write(dir.path().join("release.yaml"), "pluigns:\n  - name: p\n").unwrap();
  let out = isolated::moonlit()
    .args(["run", "--output", "plain", "-f"])
    .arg(dir.path().join("release.yaml"))
    .output()
    .unwrap();
  let text = format!(
    "{}{}",
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );
  assert!(
    text.contains("release.yaml"),
    "diagnostic must name release.yaml, got:\n{text}"
  );
  assert!(
    !text.contains("release.yml:"),
    "diagnostic must not claim release.yml, got:\n{text}"
  );
}

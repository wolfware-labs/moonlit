//! What reaches a reader that is slower than the plugins of a run.

#[path = "support/isolated.rs"]
mod isolated;

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::Duration;

use serde_json::Value;
use tempfile::TempDir;

const LINES: usize = 20_000;

fn fixture_wasm_url() -> String {
  let p = Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("../engine/tests/fixtures/test_plugin_logs.wasm")
    .canonicalize()
    .expect("fixture wasm exists");
  format!("file://{}", p.display())
}

fn run_of_a_logging_step() -> String {
  format!(
    "plugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.log-lines\n      config:\n        logLines: '{LINES}'\n",
    fixture_wasm_url()
  )
}

/// A `moonlit` process whose output nobody has read yet.
struct Unread {
  child: Child,
  _dirs: [TempDir; 2],
}

fn start(yaml: &str, args: &[&str]) -> Unread {
  let dir = tempfile::tempdir().unwrap();
  let release = dir.path().join("release.yml");
  std::fs::write(&release, yaml).unwrap();
  let (mut command, dirs) = isolated::moonlit_process();
  let child = command
    .args(args)
    .arg("-f")
    .arg(&release)
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
  Unread {
    child,
    _dirs: [dir, dirs],
  }
}

/// The JSON events a reader sees that stops for three seconds at the plugin's first line, and the exit code.
fn read_late(yaml: &str, args: &[&str]) -> (Vec<Value>, Option<i32>) {
  let mut run = start(yaml, args);
  let mut events = Vec::new();
  for line in BufReader::new(run.child.stdout.take().unwrap()).lines() {
    let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
    if event["message"] == "line 0" {
      std::thread::sleep(Duration::from_secs(3));
    }
    events.push(event);
  }
  (events, isolated::exit_code(&mut run.child))
}

fn logged(events: &[Value]) -> Vec<&str> {
  events
    .iter()
    .filter(|event| event["type"] == "step_log")
    .map(|event| event["message"].as_str().unwrap())
    .filter(|message| message.starts_with("line "))
    .collect()
}

fn every_line() -> Vec<String> {
  (0..LINES).map(|n| format!("line {n}")).collect()
}

#[test]
fn a_late_reader_gets_every_line_a_step_logs() {
  let (events, code) = read_late(&run_of_a_logging_step(), &["run", "--output", "json"]);
  assert_eq!(logged(&events).len(), LINES);
  assert_eq!(logged(&events), every_line());
  assert_eq!(code, Some(0));
}

#[test]
fn a_late_reader_gets_every_line_a_dry_run_logs_while_it_loads() {
  let yaml = format!(
    "plugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\n    config:\n      logLines: '{LINES}'\nstages:\n  build:\n    - name: s1\n      run: tp.log-lines\n",
    fixture_wasm_url()
  );
  let (events, code) = read_late(&yaml, &["run", "--output", "json", "--dry-run"]);
  assert_eq!(logged(&events).len(), LINES);
  assert_eq!(logged(&events), every_line());
  assert_eq!(code, Some(0));
}

#[test]
fn a_late_reader_still_gets_the_end_of_a_run_that_timed_out() {
  let (events, code) = read_late(&run_of_a_logging_step(), &["run", "--output", "json", "--step-timeout", "1s"]);
  let end: Vec<&str> = events
    .iter()
    .rev()
    .take(2)
    .map(|event| event["type"].as_str().unwrap())
    .collect();
  assert_eq!(end, ["error", "pipeline_finished"]);
  assert_eq!(code, Some(4));
}

#[test]
fn a_run_that_times_out_ends_though_nobody_reads() {
  for mode in ["json", "plain"] {
    let mut run = start(&run_of_a_logging_step(), &["run", "--output", mode, "--step-timeout", "1s"]);
    assert_eq!(isolated::exit_code(&mut run.child), Some(4), "{mode}");
  }
}

//! What reaches a reader that is slower than the plugins of a run.

#[path = "support/fixtures.rs"]
mod fixtures;
#[path = "support/isolated.rs"]
mod isolated;

use std::process::Stdio;
use std::time::{Duration, Instant};

use fixtures::fixture_url;
use serde_json::Value;
use tempfile::TempDir;

const LINES: usize = 20_000;

fn run_of_a_logging_step(lines: usize) -> String {
  format!(
    "plugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.log-lines\n      config:\n        logLines: '{lines}'\n",
    fixture_url("test_plugin_logs.wasm")
  )
}

fn run_of_a_plugin_that_logs_while_it_loads() -> String {
  format!(
    "plugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\n    config:\n      logLines: '{LINES}'\nstages:\n  build:\n    - name: s1\n      run: tp.log-lines\n",
    fixture_url("test_plugin_logs.wasm")
  )
}

fn start(yaml: &str, args: &[&str]) -> (isolated::Running, TempDir) {
  let dir = tempfile::tempdir().unwrap();
  let release = dir.path().join("release.yml");
  std::fs::write(&release, yaml).unwrap();
  let run = isolated::start(|command| {
    command
      .args(args)
      .arg("-f")
      .arg(&release)
      .stdout(Stdio::piped())
      .stderr(Stdio::piped());
  });
  (run, dir)
}

/// The JSON events a reader sees that stops for three seconds at the plugin's first line, and the exit code.
fn read_late(yaml: &str, args: &[&str]) -> (Vec<Value>, Option<i32>) {
  read_late_after(yaml, args, |_| {})
}

/// [`read_late`], with `act` called with the process id as the pause begins.
fn read_late_after(yaml: &str, args: &[&str], act: impl Fn(u32)) -> (Vec<Value>, Option<i32>) {
  let (mut run, _dir) = start(yaml, args);
  let stdout = run.stdout.take().unwrap();
  let mut events = Vec::new();
  for line in run.lines(stdout) {
    let event: Value = serde_json::from_str(&line).unwrap();
    if event["message"] == "line 0" {
      act(run.id());
      std::thread::sleep(Duration::from_secs(3));
    }
    events.push(event);
  }
  (events, run.exit_code())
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
  let (events, code) = read_late(&run_of_a_logging_step(LINES), &["run", "--output", "json"]);
  assert_eq!(logged(&events).len(), LINES);
  assert_eq!(logged(&events), every_line());
  assert_eq!(code, Some(0));
}

#[test]
fn a_run_that_nobody_canceled_exits_right_after_its_last_event() {
  let (mut run, _dir) = start(&run_of_a_logging_step(1), &["run", "--output", "json"]);
  let stdout = run.stdout.take().unwrap();
  let last = run.lines(stdout).find(|line| line.contains("pipeline_finished"));
  assert!(last.is_some(), "the run prints its end");
  let printed = Instant::now();
  assert_eq!(run.exit_code(), Some(0));
  // A canceled run may wait five seconds for the Ctrl-C line. This one has none to wait for.
  let waited = printed.elapsed();
  assert!(waited < Duration::from_secs(3), "{waited:?}");
}

#[test]
fn a_late_reader_gets_every_line_a_dry_run_logs_while_it_loads() {
  let yaml = run_of_a_plugin_that_logs_while_it_loads();
  let (events, code) = read_late(&yaml, &["run", "--output", "json", "--dry-run"]);
  assert_eq!(logged(&events).len(), LINES);
  assert_eq!(logged(&events), every_line());
  assert_eq!(code, Some(0));
}

#[test]
fn a_late_reader_still_gets_the_end_of_a_run_that_timed_out() {
  let (events, code) = read_late(
    &run_of_a_logging_step(LINES),
    &["run", "--output", "json", "--step-timeout", "1s"],
  );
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
    let (mut run, _dir) = start(
      &run_of_a_logging_step(LINES),
      &["run", "--output", mode, "--step-timeout", "1s"],
    );
    assert_eq!(run.exit_code(), Some(4), "{mode}");
  }
}

#[cfg(unix)]
#[test]
fn one_ctrl_c_ends_a_load_though_nobody_reads() {
  let yaml = run_of_a_plugin_that_logs_while_it_loads();
  for args in [&["run", "--output", "json"][..], &["run", "--output", "json", "--dry-run"]] {
    let (mut run, _dir) = start(&yaml, args);
    run.wait_for_unread(run.stdout.as_ref().unwrap(), 1024);
    isolated::interrupt(run.id());
    assert_eq!(run.exit_code(), Some(4), "{args:?}");
  }
}

#[cfg(unix)]
#[test]
fn a_late_reader_is_told_that_ctrl_c_ended_the_load() {
  let yaml = run_of_a_plugin_that_logs_while_it_loads();
  let args = ["run", "--output", "json", "--dry-run"];
  let (events, code) = read_late_after(&yaml, &args, isolated::interrupt);
  assert!(logged(&events).len() < LINES, "the load ran to its end");
  let last = events.last().unwrap();
  assert_eq!(last["type"], "error");
  assert!(
    last.to_string().contains("Pipeline execution was cancelled by the user."),
    "{last}"
  );
  assert_eq!(code, Some(4));
}

#[cfg(unix)]
#[test]
fn one_ctrl_c_ends_a_finished_run_though_nobody_reads() {
  let (mut run, _dir) = start(&run_of_a_logging_step(1500), &["run", "--output", "json"]);
  run.wait_for_unread(run.stdout.as_ref().unwrap(), 1024);
  // The queue holds all 1500 lines, so the step ends without a reader. Nothing outside the process shows that it did.
  std::thread::sleep(Duration::from_secs(5));
  isolated::interrupt(run.id());
  assert_eq!(run.exit_code(), Some(0));

  let stdout = run.stdout.take().unwrap();
  let last = run.lines(stdout).last().unwrap();
  assert!(
    !last.contains("pipeline_finished"),
    "the output was stuck until the end: {last}"
  );
}

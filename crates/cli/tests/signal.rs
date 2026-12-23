#![cfg(unix)]

#[path = "support/fixtures.rs"]
mod fixtures;
#[path = "support/isolated.rs"]
mod isolated;
#[path = "support/sleeping.rs"]
mod sleeping;

use sleeping::sleeping_release;
use std::process::Stdio;
use std::time::Duration;
use tempfile::TempDir;

fn start(name: &str) -> (isolated::Running, TempDir) {
  let (dir, release) = sleeping_release(name);
  let run = isolated::start(|command| {
    command
      .args(["run", "--output", "plain", "-f"])
      .arg(&release)
      .stderr(Stdio::piped())
      .stdout(Stdio::null());
  });
  (run, dir)
}

#[test]
fn ctrl_c_cancels_a_running_pipeline() {
  let (mut run, _dir) = start("demo");
  let stderr = run.stderr.take().unwrap();
  let mut lines = run.lines(stderr);
  let started = lines
    .find(|line| line.starts_with("Step 1/1"))
    .expect("the step starts before stderr closes");
  assert!(started.contains("s1"));

  isolated::interrupt(run.id());

  let rest: Vec<String> = lines.collect();
  assert_eq!(run.exit_code(), Some(4), "stderr after the step started: {rest:?}");
  assert!(rest.iter().any(|l| l.contains("Cancelling")), "{rest:?}");
}

/// Starts a run whose name alone is more than its stderr pipe holds, and returns once it is stuck in that write.
fn run_with_a_stuck_stderr() -> (isolated::Running, TempDir) {
  let (run, dir) = start(&"n".repeat(256 * 1024));
  run.wait_for_unread(run.stderr.as_ref().unwrap(), 1024);
  (run, dir)
}

#[test]
fn a_second_ctrl_c_aborts_though_nobody_reads_stderr() {
  let (mut run, _dir) = run_with_a_stuck_stderr();
  let code = run.exit_code_while(Duration::from_millis(500), |child| isolated::interrupt(child.id()));
  assert_eq!(code, Some(130));
}

#[test]
fn one_ctrl_c_ends_a_run_though_nobody_reads_stderr() {
  let (mut run, _dir) = run_with_a_stuck_stderr();
  isolated::interrupt(run.id());
  assert_eq!(run.exit_code(), Some(4));
}

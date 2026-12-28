#![cfg(unix)]

#[path = "support/fixtures.rs"]
mod fixtures;
#[path = "support/isolated.rs"]
mod isolated;
#[path = "support/sleeping.rs"]
mod sleeping;

use sleeping::sleeping_release;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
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

/// Starts a run of `yaml` in `dir` whose events go to a pipe, with the folder's `bin` first on its `PATH`.
fn start_json(dir: TempDir, yaml: &str, configure: impl FnOnce(&mut Command)) -> (isolated::Running, TempDir) {
  let release = dir.path().join("release.yml");
  std::fs::write(&release, yaml).unwrap();
  let host = std::env::var_os("PATH").unwrap();
  let folders = std::iter::once(dir.path().join("bin")).chain(std::env::split_paths(&host));
  let run = isolated::start(|command| {
    command
      .args(["run", "--output", "json", "-f"])
      .arg(&release)
      .env("PATH", std::env::join_paths(folders).unwrap())
      .stdout(Stdio::piped())
      .stderr(Stdio::null());
    configure(command);
  });
  (run, dir)
}

fn one_ctrl_c_ends_a_spinning_load(configure: impl FnOnce(&mut Command)) {
  let yaml = format!(
    "plugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\n    config:\n      spinOnInit: 'true'\nstages:\n  build:\n    - name: s1\n      run: tp.log-and-output\n",
    fixtures::fixture_url("test_plugin_spin.wasm")
  );
  let (mut run, _dir) = start_json(tempfile::tempdir().unwrap(), &yaml, configure);
  let stdout = run.stdout.take().unwrap();
  let mut lines = run.lines(stdout);
  lines
    .find(|line| line.contains("\"spinning\""))
    .expect("the plugin begins to spin before stdout closes");
  isolated::interrupt(run.id());
  assert_eq!(run.exit_code(), Some(4));
  let last = lines.last().expect("the run prints why it ended");
  assert!(last.contains("\"type\":\"error\""), "{last}");
  assert!(last.contains("Pipeline execution was cancelled by the user."), "{last}");
}

#[test]
fn one_ctrl_c_ends_a_load_whose_plugin_computes_forever() {
  one_ctrl_c_ends_a_spinning_load(|_| {});
}

#[test]
fn one_ctrl_c_ends_a_load_whose_plugin_computes_forever_on_the_only_worker() {
  one_ctrl_c_ends_a_spinning_load(|command| {
    command.env("TOKIO_WORKER_THREADS", "1");
  });
}

#[test]
fn a_program_a_plugin_started_ends_with_a_canceled_load() {
  let dir = tempfile::tempdir().unwrap();
  let bin = dir.path().join("bin");
  std::fs::create_dir(&bin).unwrap();
  let ticker = bin.join("ticker");
  let script = "#!/bin/sh\ni=0; while [ $i -lt 600 ]; do echo tick >> ticks; sleep 0.1; i=$((i+1)); done\n";
  std::fs::write(&ticker, script).unwrap();
  std::fs::set_permissions(&ticker, std::fs::Permissions::from_mode(0o755)).unwrap();

  let yaml = format!(
    "plugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\n      exec: [ticker]\n    config:\n      execOnInit: ticker\nstages:\n  build:\n    - name: s1\n      run: tp.log-and-output\n",
    fixtures::fixture_url("test_plugin.wasm")
  );
  let (mut run, dir) = start_json(dir, &yaml, |_| {});
  let ticks = || std::fs::metadata(dir.path().join("ticks")).map_or(0, |file| file.len());
  let deadline = Instant::now() + Duration::from_secs(30);
  while ticks() == 0 {
    assert!(Instant::now() < deadline, "the program starts");
    std::thread::sleep(Duration::from_millis(50));
  }

  isolated::interrupt(run.id());
  assert_eq!(run.exit_code(), Some(4));

  let deadline = Instant::now() + Duration::from_secs(30);
  loop {
    let before = ticks();
    std::thread::sleep(Duration::from_secs(1));
    if ticks() == before {
      break;
    }
    assert!(Instant::now() < deadline, "the program ends with the canceled load");
  }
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

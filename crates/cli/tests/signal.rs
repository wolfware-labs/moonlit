#![cfg(unix)]

#[path = "support/isolated.rs"]
mod isolated;

use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use tempfile::TempDir;

fn fixture_wasm_url() -> String {
  let p = Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("../engine/tests/fixtures/test_plugin.wasm")
    .canonicalize()
    .expect("fixture wasm exists");
  format!("file://{}", p.display())
}

fn sleeping_release(name: &str) -> (TempDir, PathBuf) {
  let dir = tempfile::tempdir().unwrap();
  let release = dir.path().join("release.yml");
  std::fs::write(
    &release,
    format!(
      "name: {name}\nplugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.sleep\n      config:\n        ms: '600000'\n",
      fixture_wasm_url()
    ),
  )
  .unwrap();
  (dir, release)
}

#[test]
fn ctrl_c_cancels_a_running_pipeline() {
  let (_dir, release) = sleeping_release("demo");
  let (mut command, _dirs) = isolated::moonlit_process();
  let mut child = command
    .args(["run", "--output", "plain", "-f"])
    .arg(&release)
    .stderr(Stdio::piped())
    .stdout(Stdio::null())
    .spawn()
    .unwrap();

  let (tx, rx) = mpsc::channel();
  let stderr = child.stderr.take().unwrap();
  std::thread::spawn(move || {
    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
      let _ = tx.send(line);
    }
  });

  let started = rx
    .iter()
    .find(|line| line.starts_with("Step 1/1"))
    .expect("the step starts before stderr closes");
  assert!(started.contains("s1"));

  interrupt(&child);

  let status = child.wait().unwrap();
  let rest: Vec<String> = rx
    .recv_timeout(Duration::from_secs(5))
    .into_iter()
    .chain(rx.try_iter())
    .collect();
  assert_eq!(status.code(), Some(4), "stderr after the step started: {rest:?}");
  assert!(rest.iter().any(|l| l.contains("Cancelling")), "{rest:?}");
}

/// Starts a run whose name alone is more than its stderr pipe holds, and returns once it is stuck in that write.
fn run_with_a_stuck_stderr() -> (Child, [TempDir; 2]) {
  let (dir, release) = sleeping_release(&"n".repeat(256 * 1024));
  let (mut command, dirs) = isolated::moonlit_process();
  let mut child = command
    .args(["run", "--output", "plain", "-f"])
    .arg(&release)
    .stderr(Stdio::piped())
    .stdout(Stdio::null())
    .spawn()
    .unwrap();
  wait_until_the_name_is_written(&mut child);
  (child, [dir, dirs])
}

/// Past the first line of the header comes the name, whose write cannot end.
fn wait_until_the_name_is_written(child: &mut Child) {
  let pipe = child.stderr.as_ref().unwrap().as_raw_fd();
  for _ in 0..600 {
    let mut unread: libc::c_int = 0;
    assert_eq!(unsafe { libc::ioctl(pipe, libc::FIONREAD, &raw mut unread) }, 0);
    if unread > 1024 {
      return;
    }
    std::thread::sleep(Duration::from_millis(100));
  }
  child.kill().unwrap();
  child.wait().unwrap();
  panic!("the run never printed its name");
}

fn interrupt(child: &Child) {
  let pid = libc::pid_t::try_from(child.id()).unwrap();
  assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
}

#[test]
fn a_second_ctrl_c_aborts_though_nobody_reads_stderr() {
  let (mut child, _dirs) = run_with_a_stuck_stderr();
  let code = isolated::exit_code_while(&mut child, Duration::from_millis(500), interrupt);
  assert_eq!(code, Some(130));
}

#[test]
fn one_ctrl_c_ends_a_run_though_nobody_reads_stderr() {
  let (mut child, _dirs) = run_with_a_stuck_stderr();
  interrupt(&child);
  assert_eq!(isolated::exit_code(&mut child), Some(4));
}

#![allow(dead_code, reason = "each test binary uses only some of these helpers")]

use std::ops::{Deref, DerefMut};
use std::path::PathBuf;
use std::process::Child;
use std::time::{Duration, Instant};

use tempfile::TempDir;

pub struct Moonlit {
  command: assert_cmd::Command,
  _dirs: TempDir,
}

pub fn moonlit() -> Moonlit {
  let (dirs, env) = isolated_env();
  let mut command = assert_cmd::Command::cargo_bin("moonlit").unwrap();
  command.envs(env);
  Moonlit { command, _dirs: dirs }
}

pub fn moonlit_process() -> (std::process::Command, TempDir) {
  let (dirs, env) = isolated_env();
  let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_moonlit"));
  command.envs(env);
  (command, dirs)
}

pub fn exit_code(child: &mut Child) -> Option<i32> {
  exit_code_while(child, Duration::from_millis(50), |_| {})
}

/// Runs `tick` every `interval` until the process exits. After a minute, kill the child and fail the test.
pub fn exit_code_while(child: &mut Child, interval: Duration, tick: impl Fn(&Child)) -> Option<i32> {
  let deadline = Instant::now() + Duration::from_secs(60);
  while Instant::now() < deadline {
    if let Some(status) = child.try_wait().unwrap() {
      return status.code();
    }
    tick(child);
    std::thread::sleep(interval);
  }
  child.kill().unwrap();
  child.wait().unwrap();
  panic!("moonlit still runs after a minute");
}

fn isolated_env() -> (TempDir, [(&'static str, PathBuf); 2]) {
  let dirs = tempfile::tempdir().unwrap();
  let env = [
    ("MOONLIT_HOME", dirs.path().join("home")),
    ("MOONLIT_CACHE_DIR", dirs.path().join("cache")),
  ];
  (dirs, env)
}

impl Deref for Moonlit {
  type Target = assert_cmd::Command;

  fn deref(&self) -> &Self::Target {
    &self.command
  }
}

impl DerefMut for Moonlit {
  fn deref_mut(&mut self) -> &mut Self::Target {
    &mut self.command
  }
}

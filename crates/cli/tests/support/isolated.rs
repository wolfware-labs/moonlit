#![allow(dead_code, reason = "each test binary uses only some of these helpers")]

use std::io::{BufRead, BufReader, Read};
use std::ops::{Deref, DerefMut};
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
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

/// Removes line wrapping and the vertical border from a plain error report.
pub fn unwrapped_stderr(output: &std::process::Output) -> String {
  String::from_utf8_lossy(&output.stderr)
    .split_whitespace()
    .filter(|word| *word != "│")
    .collect::<Vec<_>>()
    .join(" ")
}

const LIMIT: Duration = Duration::from_secs(120);

/// A spawned `moonlit` that must end within [`LIMIT`]. Dropping it kills the process.
pub struct Running {
  child: Child,
  deadline: Instant,
  _dirs: TempDir,
}

/// Starts `moonlit` with the arguments and pipes that `configure` sets.
pub fn start(configure: impl FnOnce(&mut Command)) -> Running {
  let (mut command, dirs) = moonlit_process();
  configure(&mut command);
  Running {
    child: command.spawn().unwrap(),
    deadline: Instant::now() + LIMIT,
    _dirs: dirs,
  }
}

impl Running {
  /// The lines of `pipe` until it closes. Only a few lines are read ahead, so a caller that pauses is a slow reader.
  pub fn lines<P: Read + Send + 'static>(&self, pipe: P) -> impl Iterator<Item = String> + use<P> {
    let deadline = self.deadline;
    let (sender, lines) = sync_channel(64);
    std::thread::spawn(move || {
      for line in BufReader::new(pipe).lines() {
        if sender.send(line).is_err() {
          return;
        }
      }
    });
    std::iter::from_fn(move || {
      let now = Instant::now();
      assert!(now < deadline, "moonlit kept its output open for {LIMIT:?}");
      match lines.recv_timeout(deadline - now) {
        Ok(line) => Some(line.unwrap()),
        Err(RecvTimeoutError::Disconnected) => None,
        Err(RecvTimeoutError::Timeout) => panic!("moonlit kept its output open for {LIMIT:?}"),
      }
    })
  }

  pub fn exit_code(&mut self) -> Option<i32> {
    self.exit_code_while(Duration::from_millis(50), |_| {})
  }

  /// Runs `tick` every `interval` until the process exits.
  pub fn exit_code_while(&mut self, interval: Duration, tick: impl Fn(&Child)) -> Option<i32> {
    while Instant::now() < self.deadline {
      if let Some(status) = self.child.try_wait().unwrap() {
        return status.code();
      }
      tick(&self.child);
      std::thread::sleep(interval);
    }
    panic!("moonlit still runs after {LIMIT:?}");
  }

  /// Waits until `pipe` holds more than `bytes` that nobody has read. A pipe may hold only 4 KiB, so ask for less.
  #[cfg(unix)]
  pub fn wait_for_unread(&self, pipe: &impl AsRawFd, bytes: libc::c_int) {
    while Instant::now() < self.deadline {
      let mut unread: libc::c_int = 0;
      assert_eq!(unsafe { libc::ioctl(pipe.as_raw_fd(), libc::FIONREAD, &raw mut unread) }, 0);
      if unread > bytes {
        return;
      }
      std::thread::sleep(Duration::from_millis(100));
    }
    panic!("moonlit wrote too little in {LIMIT:?}");
  }
}

impl Drop for Running {
  fn drop(&mut self) {
    let _ = self.child.kill();
    let _ = self.child.wait();
  }
}

impl Deref for Running {
  type Target = Child;

  fn deref(&self) -> &Self::Target {
    &self.child
  }
}

impl DerefMut for Running {
  fn deref_mut(&mut self) -> &mut Self::Target {
    &mut self.child
  }
}

#[cfg(unix)]
pub fn interrupt(id: u32) {
  let pid = libc::pid_t::try_from(id).unwrap();
  assert_eq!(unsafe { libc::kill(pid, libc::SIGINT) }, 0);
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

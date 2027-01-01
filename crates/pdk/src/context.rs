//! [`Context`], and the [`Host`] bridge behind it.
//!
//! `Host` abstracts the generated WIT imports, so the same middleware runs
//! against the real host under wasm or a [`MockHost`](crate::testing::MockHost)
//! in a native test.

use std::any::Any;
use std::cell::RefCell;
use std::fmt;
use std::path::PathBuf;

/// Why [`Context::file_path`] rejected a file name.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FilePathError {
  /// The name is empty or contains only whitespace.
  Blank,
  /// The name contains a NUL byte.
  Nul,
  /// The name starts with a separator or contains a colon.
  NotRelative,
  /// A path segment is `..`.
  Parent,
}

impl fmt::Display for FilePathError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(match self {
      Self::Blank => "file path must not be blank",
      Self::Nul => "file path must not contain NUL",
      Self::NotRelative => "file path must be relative and contain no colon",
      Self::Parent => "file path must not contain a parent segment",
    })
  }
}

impl std::error::Error for FilePathError {}

/// Log severity surfaced to the CLI renderer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LogLevel {
  Debug,
  Info,
  Warn,
  Error,
}

/// The capabilities `Context` needs from the environment.
pub trait Host {
  fn log(&self, level: LogLevel, message: &str);
  fn get_config(&self, path: &str) -> Option<String>;
  fn report_progress(&self, message: &str);
  /// Run a subprocess to completion, capturing output.
  fn process_run(&self, cmd: &crate::process::ProcessCommand) -> Result<crate::process::ProcessOutput, String>;
  /// Spawn a subprocess for streaming.
  fn process_spawn(&self, cmd: &crate::process::ProcessCommand) -> Result<Box<dyn crate::process::ChildHandle>, String>;
  /// Perform a blocking HTTP round-trip.
  fn http_send(&self, req: &crate::http::HttpRequestData) -> Result<crate::http::HttpResponseData, String>;
  /// Read an environment variable (routes to `wasi:cli/environment`, already
  /// permission-filtered by the engine). `None` if unset or filtered out.
  fn env_var(&self, name: &str) -> Option<String>;
  /// All visible environment variables.
  fn env_vars(&self) -> Vec<(String, String)>;
  /// Cryptographically-strong random bytes (routes to `wasi:random` on the
  /// real host; a deterministic mock in tests). Returns at least `n` bytes.
  fn random_bytes(&self, n: usize) -> Vec<u8>;
  /// Monotonic clock reading in nanoseconds (routes to
  /// `wasi:clocks/monotonic-clock` on the real host; a controllable mock in
  /// tests). Never decreases.
  fn monotonic_nanos(&self) -> u64;
  /// Sleep for `nanos` nanoseconds (routes to `wasi:clocks/monotonic-clock`
  /// `subscribe-duration().block()` on the real host; recorded, no real wait,
  /// in tests).
  fn sleep_nanos(&self, nanos: u64);
}

/// Execution context handed to every middleware.
pub struct Context<'a> {
  host: &'a dyn Host,
  working_dir: String,
  step_name: String,
  warnings: RefCell<Vec<String>>,
  state: Option<&'a dyn Any>,
  plugin_config: Option<&'a dyn Any>,
}

impl<'a> Context<'a> {
  #[must_use]
  pub fn new(host: &'a dyn Host, working_dir: String, step_name: String) -> Self {
    Self {
      host,
      working_dir,
      step_name,
      warnings: RefCell::default(),
      state: None,
      plugin_config: None,
    }
  }
  #[must_use]
  pub fn with_state(mut self, state: &'a dyn Any) -> Self {
    self.state = Some(state);
    self
  }
  #[must_use]
  pub fn with_plugin_config(mut self, cfg: &'a dyn Any) -> Self {
    self.plugin_config = Some(cfg);
    self
  }

  pub fn log_debug(&self, msg: &str) {
    self.host.log(LogLevel::Debug, msg);
  }
  pub fn log_info(&self, msg: &str) {
    self.host.log(LogLevel::Info, msg);
  }
  /// Log a warning immediately without attaching it to the step result.
  pub fn log_warn(&self, msg: &str) {
    self.host.log(LogLevel::Warn, msg);
  }
  pub fn log_error(&self, msg: &str) {
    self.host.log(LogLevel::Error, msg);
  }
  pub fn progress(&self, msg: &str) {
    self.host.report_progress(msg);
  }

  /// Append a warning to this step's result without logging it.
  /// Warnings keep their order even if the step later returns an error.
  pub fn add_warning(&self, message: impl Into<String>) {
    let message = message.into();
    self.warnings.borrow_mut().push(message);
  }

  pub(crate) fn take_warnings(&self) -> Vec<String> {
    self.warnings.take()
  }

  /// Returns the path of the working directory on the host.
  /// Pass it to a child process. To open a file, use [`Self::file_path`].
  #[must_use]
  pub fn working_dir(&self) -> &str {
    &self.working_dir
  }

  /// Returns the path a plugin can use for file I/O in its working directory.
  /// Native code joins the name to [`Self::working_dir`]. A WebAssembly
  /// component uses the name unchanged, relative to the preopened directory.
  /// Use [`Self::working_dir`] for the host path of a child process.
  ///
  /// Both `/` and `\` count as separators for validation. The name must be
  /// relative and nonblank, with no NUL, colon or `..` segment. Its spelling
  /// stays intact. This check does no I/O, resolves no symlinks and grants
  /// no access. The file need not exist.
  pub fn file_path(&self, relative: &str) -> Result<PathBuf, FilePathError> {
    if relative.trim().is_empty() {
      return Err(FilePathError::Blank);
    }
    if relative.contains('\0') {
      return Err(FilePathError::Nul);
    }
    if relative.starts_with(['/', '\\']) || relative.contains(':') {
      return Err(FilePathError::NotRelative);
    }
    if relative.split(['/', '\\']).any(|part| part == "..") {
      return Err(FilePathError::Parent);
    }
    #[cfg(target_arch = "wasm32")]
    let path = PathBuf::from(relative);
    #[cfg(not(target_arch = "wasm32"))]
    let path = std::path::Path::new(self.working_dir()).join(relative);
    Ok(path)
  }

  #[must_use]
  pub fn step_name(&self) -> &str {
    &self.step_name
  }

  /// Raw accumulated config at `path` (`:`-separated), parsed from json-value.
  #[must_use]
  pub fn get_config(&self, path: &str) -> Option<serde_json::Value> {
    let raw = self.host.get_config(path)?;
    serde_json::from_str(&raw).ok()
  }
  /// Config at `path`, coerced (§5.4) into `T`. `None` if absent or on error.
  #[must_use]
  pub fn get_config_as<T: serde::de::DeserializeOwned>(&self, path: &str) -> Option<T> {
    let raw = self.host.get_config(path)?;
    crate::config::from_json_value(&raw).ok()
  }

  /// Environment access.
  #[must_use]
  pub fn env(&self) -> crate::env::Env<'a> {
    crate::env::Env::new(self.host)
  }

  /// Monotonic clock access.
  #[must_use]
  pub fn clock(&self) -> crate::clock::Clock<'a> {
    crate::clock::Clock::new(self.host)
  }

  /// Randomness access.
  #[must_use]
  pub fn random(&self) -> crate::random::Random<'a> {
    crate::random::Random::new(self.host)
  }

  /// Subprocess builder for `program`.
  pub fn command(&self, program: impl Into<String>) -> crate::process::Command<'a> {
    crate::process::Command::new(self.host, program)
  }

  /// Blocking HTTP client.
  #[must_use]
  pub fn http(&self) -> crate::http::Http<'a> {
    crate::http::Http::new(self.host)
  }

  /// The plugin's shared state. Panics if the plugin declared no `state:`.
  #[must_use]
  pub fn state<T: 'static>(&self) -> &T {
    self
      .state
      .expect("this plugin declared no `state:` in moonlit_plugin!")
      .downcast_ref::<T>()
      .expect("state type mismatch")
  }
  /// The typed plugin-level config. Panics if the plugin declared no `config:`.
  #[must_use]
  pub fn plugin_config<T: 'static>(&self) -> &T {
    self
      .plugin_config
      .expect("this plugin declared no `config:` in moonlit_plugin!")
      .downcast_ref::<T>()
      .expect("plugin config type mismatch")
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::testing::MockHost;

  #[test]
  fn file_path_accepts_relative_names() {
    let host = MockHost::new();
    let ctx = Context::new(&host, "work".into(), "read".into());
    for name in [
      ".",
      ".env",
      "dir/file",
      "missing/leaf",
      " x ",
      " . ",
      "a/ /b",
      "é/版本",
      "a..b",
      "./x",
      "a//b/",
      r"a\\b\",
      " .. ",
    ] {
      let expected = std::path::Path::new("work").join(name);
      assert_eq!(ctx.file_path(name).unwrap().as_os_str(), expected.as_os_str(), "{name:?}");
    }
  }

  #[test]
  fn file_path_rejects_invalid_names() {
    use crate::FilePathError;

    let host = MockHost::new();
    let ctx = Context::new(&host, "work".into(), "read".into());
    let long = "dir/".repeat(1024);
    let late_colon = format!("{long}file:stream");
    let late_parent = format!("{long}..");
    let cases: &[(FilePathError, &str, &[&str])] = &[
      (
        FilePathError::Blank,
        "file path must not be blank",
        &["", " \t\n", "\u{3000}"],
      ),
      (FilePathError::Nul, "file path must not contain NUL", &["a\0b", "/..\0:x"]),
      (
        FilePathError::NotRelative,
        "file path must be relative and contain no colon",
        &[
          "/x",
          r"\x",
          "//host/x",
          r"\\host\x",
          "C:x",
          r"C:\x",
          "a/b:c",
          "../x:y",
          &late_colon,
        ],
      ),
      (
        FilePathError::Parent,
        "file path must not contain a parent segment",
        &["..", "../x", "a/..", r"a\..\b", r"a\../b", r"a/..\b", &late_parent],
      ),
    ];
    for (expected, message, names) in cases {
      for &name in *names {
        let error = ctx.file_path(name).unwrap_err();
        assert_eq!(&error, expected, "{name:?}");
        assert_eq!(error.to_string(), *message, "{name:?}");
      }
    }
  }

  #[test]
  fn log_and_progress_route_to_host() {
    let host = MockHost::new();
    let ctx = Context::new(&host, "/w".into(), "compile".into());
    ctx.log_info("hi");
    ctx.log_error("bad");
    ctx.progress("50%");
    assert_eq!(ctx.working_dir(), "/w");
    assert_eq!(ctx.step_name(), "compile");
    assert_eq!(
      host.logs(),
      vec![(LogLevel::Info, "hi".to_string()), (LogLevel::Error, "bad".to_string()),]
    );
    assert_eq!(host.progress(), vec!["50%".to_string()]);
  }

  #[test]
  fn debug_and_warn_logs_route_to_host() {
    let host = MockHost::new();
    let ctx = Context::new(&host, "/w".into(), "s".into());
    ctx.log_debug("d");
    ctx.log_warn("w");
    assert_eq!(
      host.logs(),
      vec![(LogLevel::Debug, "d".to_string()), (LogLevel::Warn, "w".to_string())]
    );
  }

  #[test]
  fn get_config_parses_and_coerces() {
    let host = MockHost::new().with_config("plugin:port", "\"8080\"");
    let ctx = Context::new(&host, "/w".into(), "s".into());
    assert_eq!(ctx.get_config("plugin:port"), Some(serde_json::json!("8080")));
    assert_eq!(ctx.get_config_as::<i64>("plugin:port"), Some(8080));
    assert_eq!(ctx.get_config_as::<i64>("missing"), None);
  }

  #[test]
  fn state_downcasts() {
    struct S {
      n: u32,
    }
    let host = MockHost::new();
    let s = S { n: 7 };
    let ctx = Context::new(&host, "/w".into(), "s".into()).with_state(&s);
    assert_eq!(ctx.state::<S>().n, 7);
  }

  #[test]
  #[should_panic(expected = "this plugin declared no `state:` in moonlit_plugin!")]
  fn state_panics_when_plugin_declared_none() {
    struct S;
    let host = MockHost::new();
    let ctx = Context::new(&host, "/w".into(), "s".into());
    let _ = ctx.state::<S>();
  }

  #[test]
  #[should_panic(expected = "this plugin declared no `config:` in moonlit_plugin!")]
  fn plugin_config_panics_when_plugin_declared_none() {
    struct C;
    let host = MockHost::new();
    let ctx = Context::new(&host, "/w".into(), "s".into());
    let _ = ctx.plugin_config::<C>();
  }
}

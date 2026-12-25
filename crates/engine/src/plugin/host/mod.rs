mod auth;
mod child_process;
// pub mod error;
mod net;
pub mod state;

use crate::logging::LogLevel;
use crate::plugin::host::state::HostState;
use crate::plugin::wit;
pub use auth::{build_globset, build_wasi_ctx};
pub use child_process::{ChildProcess, ChildSandbox, drive_relative};
pub use net::{AllowlistHooks, load_machine_trust};
use std::pin::Pin;
use wasmtime::component::{HasSelf, Linker};

pub(crate) fn link(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
  wasmtime_wasi::p2::add_to_linker_async(linker)?;
  wasmtime_wasi_http::p2::add_only_http_to_linker_async(linker)?;
  wit::moonlit::plugin::host::add_to_linker::<_, HasSelf<_>>(linker, |s| s)?;
  wit::moonlit::plugin::process::add_to_linker::<_, HasSelf<_>>(linker, |s| s)?;
  Ok(())
}

pub trait HostEventSink: Send + Sync {
  fn log(&self, step: &str, level: LogLevel, message: &str);
  fn progress(&self, step: &str, message: &str);

  /// Waits until the sink wants more. The host calls it after each line or progress message a plugin sends, so a slow
  /// reader slows the plugin. `log` and `progress` keep what they are given without waiting for this.
  fn ready(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
    Box::pin(std::future::ready(()))
  }
}

/// A sink that drops every log line and progress message.
pub struct NullSink;

impl HostEventSink for NullSink {
  fn log(&self, _step: &str, _level: LogLevel, _message: &str) {}
  fn progress(&self, _step: &str, _message: &str) {}
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseContext {
  pub working_directory: String,
  pub step_name: String,
}

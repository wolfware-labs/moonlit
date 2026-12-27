#![allow(clippy::result_large_err)]

pub mod config;
#[cfg(feature = "runtime")]
mod data;
#[cfg(feature = "runtime")]
mod error;
#[cfg(feature = "runtime")]
mod events;
#[cfg(feature = "runtime")]
mod expr;
#[cfg(feature = "runtime")]
mod loader;
#[cfg(feature = "runtime")]
pub mod manifest;
#[cfg(feature = "runtime")]
mod model;
#[cfg(feature = "runtime")]
mod runner;

#[cfg(feature = "runtime")]
pub(crate) use crate::pipeline::data::PipelineData;
#[cfg(feature = "runtime")]
pub use crate::pipeline::error::{IncompatiblePlugin, PipelineError};
#[cfg(feature = "runtime")]
pub use crate::pipeline::events::{EventReceiver, EventSender, event_channel};
#[cfg(feature = "runtime")]
use crate::pipeline::model::FlatStep;
#[cfg(feature = "runtime")]
pub use crate::pipeline::model::{PipelineEvent, PipelineOptions, PipelineSummary, StepResult};
#[cfg(feature = "runtime")]
use crate::plugin::PluginInstance;
#[cfg(feature = "runtime")]
use indexmap::IndexMap;
#[cfg(feature = "runtime")]
use std::path::PathBuf;
#[cfg(feature = "runtime")]
use std::time::Duration;

#[cfg(feature = "runtime")]
#[must_use = "a loaded pipeline does nothing until `.run()` is called"]
pub struct Pipeline {
  plugins: IndexMap<String, PluginInstance>,
  steps: Vec<FlatStep>,
  working_directory: PathBuf,
  step_timeout: Option<Duration>,
  data: PipelineData,
}

#[cfg(feature = "runtime")]
impl Pipeline {
  #[must_use]
  pub fn step_count(&self) -> usize {
    self.steps.len()
  }

  #[must_use]
  pub fn plugin_names(&self) -> Vec<&str> {
    self.plugins.keys().map(String::as_str).collect()
  }
}

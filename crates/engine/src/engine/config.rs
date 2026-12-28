use crate::engine::CallLimits;
use std::path::PathBuf;
use std::time::Duration;

pub struct EngineSettings {
  pub cache_dir: Option<PathBuf>,
  pub tag_ttl: Duration,
  pub call_limits: CallLimits,
}

impl Default for EngineSettings {
  fn default() -> Self {
    Self {
      cache_dir: None,
      tag_ttl: Duration::from_mins(15),
      call_limits: CallLimits::default(),
    }
  }
}

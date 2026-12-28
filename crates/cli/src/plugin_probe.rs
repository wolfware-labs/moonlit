use std::sync::Arc;
use std::time::Duration;

use crate::display::display_safe_text;
use moonlit_engine::cache::Cache;
use moonlit_engine::engine::config::EngineSettings;
use moonlit_engine::engine::{CallLimits, Engine};
use moonlit_engine::pipeline::config::Permissions;
use moonlit_engine::plugin::host::{HostEventSink, NullSink};
use moonlit_engine::plugin::middleware::MiddlewareInfo;
use moonlit_engine::plugin::resolver::{PluginSource, ResolveError, ResolveOptions, resolve};
use moonlit_engine::plugin::world::{self, WorldError, WorldMismatch};
use moonlit_engine::plugin::{Plugin, PluginInstanceConfig, PluginMetadata};

/// How long a plugin may take to answer one question about itself.
const CALL_LIMIT: Duration = Duration::from_secs(5);

/// What a plugin component says about itself.
#[derive(Debug)]
pub struct Probe {
  pub meta: PluginMetadata,
  pub middlewares: Vec<MiddlewareInfo>,
}

/// Why a plugin could not be probed.
#[derive(Debug, thiserror::Error)]
pub enum ProbeError {
  /// The URL could not be resolved to a component through the cache.
  #[error("cannot resolve '{url}': {message}")]
  Resolve { url: String, message: String, network: bool },
  /// The component targets a plugin contract this CLI does not support.
  #[error("'{url}': {mismatch}")]
  Incompatible { url: String, mismatch: WorldMismatch },
  /// The component could not be read or instantiated.
  #[error("cannot load '{url}': {message}")]
  Load { url: String, message: String },
}

/// Resolves a plugin URL through the cache and asks the component for its metadata and middlewares.
pub async fn probe(url: &str) -> Result<Probe, ProbeError> {
  let resolve_error = |message: String, network: bool| ProbeError::Resolve {
    url: url.to_string(),
    message,
    network,
  };
  let load_error = |message: String| ProbeError::Load {
    url: url.to_string(),
    message,
  };
  let source = url.parse::<PluginSource>().map_err(|e| resolve_error(e.to_string(), false))?;
  let cache = Cache::new().map_err(|e| resolve_error(e.to_string(), false))?;
  let resolved = resolve(&source, &ResolveOptions::default(), &cache, None)
    .await
    .map_err(|e| resolve_error(e.to_string(), matches!(e, ResolveError::Network(_))))?;
  let bytes = std::fs::read(&resolved.wasm_path).map_err(|e| load_error(e.to_string()))?;
  world::check(&bytes).map_err(|e| match e {
    WorldError::Mismatch(mismatch) => ProbeError::Incompatible {
      url: url.to_string(),
      mismatch,
    },
    WorldError::Load(e) => load_error(e.to_string()),
  })?;
  let (meta, middlewares) = introspect(&bytes).await.map_err(|e| load_error(e.to_string()))?;
  Ok(Probe { meta, middlewares })
}

/// Instantiates a component with no permissions and reads its metadata and middlewares.
/// The error text comes back escaped for the terminal.
pub async fn introspect(bytes: &[u8]) -> anyhow::Result<(PluginMetadata, Vec<MiddlewareInfo>)> {
  read_plugin(bytes, Arc::new(NullSink)).await.map_err(|e| for_terminal(&e))
}

fn for_terminal(error: &anyhow::Error) -> anyhow::Error {
  anyhow::anyhow!(display_safe_text(&error.to_string()))
}

async fn read_plugin(bytes: &[u8], events: Arc<dyn HostEventSink>) -> anyhow::Result<(PluginMetadata, Vec<MiddlewareInfo>)> {
  let engine = Engine::new(EngineSettings {
    call_limits: CallLimits {
      elapsed: Some(CALL_LIMIT),
      ..CallLimits::default()
    },
    ..EngineSettings::default()
  })?;
  let cfg = PluginInstanceConfig {
    working_directory: std::env::temp_dir(),
    permissions: Permissions::deny(),
    config_view: serde_json::json!({}),
    env_snapshot: vec![],
  };
  let mut plugin_instance = Plugin::instantiate(&engine, bytes, cfg, events).await?;
  let meta = plugin_instance.describe().await?;
  // Nothing is granted here, so a plugin that tries an optional permission while it lists its middlewares is refused;
  // the instance has to know the declarations for that refusal to be a warning and not a failed probe.
  plugin_instance.set_declared(meta.permissions.clone());
  let mws = plugin_instance.list_middlewares().await?;
  Ok((meta, mws))
}

#[cfg(test)]
mod tests {
  use super::*;
  use moonlit_engine::logging::LogLevel;
  use std::sync::Mutex;

  #[derive(Default)]
  struct RecordingSink {
    grants: Mutex<Vec<String>>,
  }

  impl HostEventSink for RecordingSink {
    fn log(&self, _step: &str, _level: LogLevel, message: &str) {
      if message.starts_with("plugin grants") {
        self.grants.lock().unwrap().push(message.to_owned());
      }
    }

    fn progress(&self, _step: &str, _message: &str) {}
  }

  #[tokio::test]
  async fn read_plugin_instantiates_the_component_without_permissions() {
    let component = include_bytes!("../../engine/tests/fixtures/test_plugin.wasm");
    let sink = Arc::new(RecordingSink::default());
    read_plugin(component, sink.clone()).await.expect("read the test plugin");

    assert_eq!(
      sink.grants.lock().unwrap().as_slice(),
      ["plugin grants \u{2014} network=[] exec=[] env=[] filesystem=None"]
    );
  }

  #[test]
  fn recording_sink_ignores_progress_and_unrelated_logs() {
    let sink = RecordingSink::default();
    sink.progress("", "plugin grants \u{2014} network=[] exec=[] env=[] filesystem=None");
    sink.log("", LogLevel::Debug, "reading plugin metadata");

    assert!(sink.grants.lock().unwrap().is_empty());
  }

  #[test]
  fn an_introspection_error_is_escaped_for_the_terminal() {
    let shown = for_terminal(&anyhow::anyhow!("blocked from running 'git\u{1b}[2K'\nat list")).to_string();
    assert_eq!(shown, "blocked from running 'git\\x1b[2K'\nat list");
  }
}

mod error;
mod instance;
pub mod middleware;
pub mod resolver;
pub mod wit;
// mod expr;
mod artifact;
pub mod host;
pub mod permissions;
pub mod publish;
pub mod world;

use crate::engine::Engine;
use crate::logging::LogLevel;
pub use crate::plugin::error::PluginError;
use crate::plugin::host::{AllowlistHooks, ChildSandbox, build_globset, build_wasi_ctx};
pub use crate::plugin::instance::{PluginInstance, PluginInstanceConfig};
use crate::plugin::wit::PluginHost;
use host::HostEventSink;
use host::state::{DenialLog, HostState};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub struct PluginMetadata {
  pub name: String,
  pub version: String,
  pub description: String,
  pub icon: Option<String>,
  pub permissions: Vec<permissions::DeclaredPermission>,
}

pub struct Plugin;

impl Plugin {
  pub async fn instantiate(
    engine: &Engine,
    component_bytes: &[u8],
    cfg: PluginInstanceConfig,
    events: Arc<dyn HostEventSink>,
  ) -> Result<PluginInstance, PluginError> {
    let wasi = build_wasi_ctx(&cfg).map_err(|e| PluginError::Instantiate(format!("{e:#}")))?;
    events.log(
      "",
      LogLevel::Debug,
      &format!(
        "plugin grants — network={:?} exec={:?} env={:?} filesystem={:?}",
        cfg.permissions.network, cfg.permissions.exec, cfg.permissions.env, cfg.permissions.filesystem
      ),
    );

    let denials = DenialLog::default();
    let mut store = engine.build_store(HostState::new(
      wasi,
      AllowlistHooks::new(&cfg.permissions, events.clone(), denials.clone()),
      events,
      cfg.config_view,
      build_globset(&cfg.permissions.exec),
      ChildSandbox::new(&cfg.working_directory, &cfg.permissions.env, &cfg.env_snapshot),
      denials,
    ));

    let component = engine
      .load_component(component_bytes)
      .map_err(|e| PluginError::Compile(e.to_string()))?;

    let mut linker = engine.new_linker();
    host::link(&mut linker).map_err(|e| PluginError::Link(format!("{e:#}")))?;

    let limits = engine.call_limits();
    let bindings = limits
      .run(PluginHost::instantiate_async(&mut store, &component, &linker))
      .await
      .map_err(|e| PluginError::Instantiate(format!("{e:#}")))?;

    Ok(PluginInstance::new(store, bindings, limits))
  }
}

#[path = "support/within.rs"]
mod within;

use std::sync::Arc;
use std::time::Duration;

use moonlit_engine::engine::config::EngineSettings;
use moonlit_engine::engine::{CallLimits, Engine};
use moonlit_engine::pipeline::config::Permissions;
use moonlit_engine::plugin::host::{NullSink, ReleaseContext};
use moonlit_engine::plugin::{Plugin, PluginError, PluginInstance, PluginInstanceConfig};
use within::within_limit;

const FIXTURE: &[u8] = include_bytes!("fixtures/test_plugin.wasm");
const SPINS_EVERYWHERE: &str = include_str!("fixtures/spins_everywhere.wat");

/// Time in which other processes run counts too, so a good call needs room under it on a busy machine.
const SHORT_CPU: CallLimits = CallLimits {
  cpu: Duration::from_millis(500),
  elapsed: None,
};

fn engine(call_limits: CallLimits) -> Engine {
  let cache = tempfile::tempdir().unwrap();
  Engine::new(EngineSettings {
    cache_dir: Some(cache.path().to_path_buf()),
    call_limits,
    ..EngineSettings::default()
  })
  .unwrap()
}

async fn instance(component: &[u8], call_limits: CallLimits) -> PluginInstance {
  let config = PluginInstanceConfig {
    working_directory: std::env::temp_dir(),
    permissions: Permissions::deny(),
    config_view: serde_json::json!({}),
    env_snapshot: vec![],
  };
  Plugin::instantiate(&engine(call_limits), component, config, Arc::new(NullSink))
    .await
    .unwrap()
}

fn context() -> ReleaseContext {
  ReleaseContext {
    working_directory: "/work".to_string(),
    step_name: "s1".to_string(),
  }
}

#[tokio::test]
async fn every_call_that_computes_forever_ends_at_the_cpu_time_limit() {
  let component = wat::parse_str(SPINS_EVERYWHERE).unwrap();
  let config = serde_json::json!({});

  let mut plugin = instance(&component, SHORT_CPU).await;
  let described = within_limit(plugin.describe()).await.unwrap_err().to_string();
  let mut plugin = instance(&component, SHORT_CPU).await;
  let initialized = within_limit(plugin.init(&config)).await.unwrap_err();
  let mut plugin = instance(&component, SHORT_CPU).await;
  let listed = within_limit(plugin.list_middlewares()).await.unwrap_err().to_string();
  let mut plugin = instance(&component, SHORT_CPU).await;
  let executed = within_limit(plugin.execute("any", context(), &config))
    .await
    .unwrap_err()
    .to_string();

  for error in [described, initialized, listed, executed] {
    assert!(error.contains("it reached its CPU time limit of 500ms"), "{error}");
  }
}

#[tokio::test]
async fn a_component_that_computes_forever_as_it_starts_does_not_load() {
  let component = wat::parse_str(SPINS_EVERYWHERE.replace(
    "(core module $m",
    "(core module $m (start $start) (func $start (drop (call $spin)))",
  ))
  .unwrap();
  let config = PluginInstanceConfig {
    working_directory: std::env::temp_dir(),
    permissions: Permissions::deny(),
    config_view: serde_json::json!({}),
    env_snapshot: vec![],
  };
  let engine = engine(SHORT_CPU);
  let load = Plugin::instantiate(&engine, &component, config, Arc::new(NullSink));
  let Err(PluginError::Instantiate(message)) = within_limit(load).await else {
    panic!("the start function never returns");
  };
  assert_eq!(message, "it reached its CPU time limit of 500ms");
}

#[tokio::test]
async fn time_a_plugin_waits_does_not_count_toward_the_cpu_time_limit() {
  let mut plugin = instance(FIXTURE, SHORT_CPU).await;
  let config = serde_json::json!({ "ms": "2000" });
  let result = within_limit(plugin.execute("sleep", context(), &config)).await.unwrap();
  assert!(result.successful, "{:?}", result.error_message);
}

#[tokio::test]
async fn a_call_that_waits_forever_ends_at_the_elapsed_limit() {
  let limits = CallLimits {
    elapsed: Some(Duration::from_millis(500)),
    ..CallLimits::default()
  };
  let mut plugin = instance(FIXTURE, limits).await;
  let config = serde_json::json!({ "ms": "600000" });
  let error = within_limit(plugin.execute("sleep", context(), &config)).await.unwrap_err();
  assert!(matches!(error, PluginError::Trap { .. }), "{error:?}");
  assert!(error.to_string().contains("it did not finish within 500ms"), "{error}");
}

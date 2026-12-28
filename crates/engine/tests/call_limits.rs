#[path = "support/pipeline.rs"]
mod pipeline;
#[path = "support/within.rs"]
mod within;

use std::sync::Arc;
use std::time::Duration;

use moonlit_engine::engine::config::EngineSettings;
use moonlit_engine::engine::{CallLimits, Engine};
use moonlit_engine::pipeline::config::Permissions;
use moonlit_engine::pipeline::{Pipeline, PipelineOptions, PipelineSummary, event_channel};
use moonlit_engine::plugin::host::{NullSink, ReleaseContext};
use moonlit_engine::plugin::{Plugin, PluginError, PluginInstance, PluginInstanceConfig};
use pipeline::{fixture_url, manifest, opts};
use tokio_util::sync::CancellationToken;
use within::within_limit;

const FIXTURE: &[u8] = include_bytes!("fixtures/test_plugin.wasm");
const SPIN: &[u8] = include_bytes!("fixtures/test_plugin_spin.wasm");
const SPINS_EVERYWHERE: &str = include_str!("fixtures/spins_everywhere.wat");

/// Time in which other processes run counts too, so a good call needs room under it on a busy machine.
const SHORT_CPU: CallLimits = CallLimits {
  cpu: Duration::from_millis(500),
  elapsed: None,
};

/// Work that takes every machine longer than [`SHORT_CPU`]: each round needs the result of the one before it.
const LONG_WORK: &str = "{rounds: '1500000000'}";
const LITTLE_WORK: &str = "{rounds: '1'}";
const ENDLESS_WORK: &str = "{}";

fn engine(call_limits: CallLimits) -> Engine {
  let cache = tempfile::tempdir().unwrap();
  Engine::new(EngineSettings {
    cache_dir: Some(cache.path().to_path_buf()),
    call_limits,
    ..EngineSettings::default()
  })
  .unwrap()
}

fn config() -> PluginInstanceConfig {
  PluginInstanceConfig {
    working_directory: std::env::temp_dir(),
    permissions: Permissions::deny(),
    config_view: serde_json::json!({}),
    env_snapshot: vec![],
  }
}

async fn instance(component: &[u8], call_limits: CallLimits) -> PluginInstance {
  Plugin::instantiate(&engine(call_limits), component, config(), Arc::new(NullSink))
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
  let engine = engine(SHORT_CPU);
  let load = Plugin::instantiate(&engine, &component, config(), Arc::new(NullSink));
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

#[tokio::test(start_paused = true)]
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

#[tokio::test(start_paused = true)]
async fn an_instance_that_reached_a_limit_refuses_every_later_call() {
  let short_elapsed = CallLimits {
    elapsed: Some(Duration::from_millis(500)),
    ..CallLimits::default()
  };
  let endless = serde_json::json!({ "ms": "600000" });
  let config = serde_json::json!({});
  for (middleware, limits) in [("spin", SHORT_CPU), ("sleep", short_elapsed)] {
    let mut plugin = instance(SPIN, limits).await;
    within_limit(plugin.execute(middleware, context(), &endless))
      .await
      .unwrap_err();

    assert!(plugin.describe().await.is_err(), "describe after {middleware}");
    assert!(plugin.init(&config).await.is_err(), "init after {middleware}");
    assert!(
      plugin.list_middlewares().await.is_err(),
      "list-middlewares after {middleware}"
    );
    let executed = plugin.execute("log-and-output", context(), &config).await;
    assert!(executed.is_err(), "execute after {middleware}: {executed:?}");
  }
}

/// Runs steps `s1` and `s2` of one plugin, each given as its extra fields and its config.
async fn run_steps(cpu: Duration, steps: [(&str, &str); 2]) -> Result<PipelineSummary, String> {
  let [first, second] = steps.map(|(fields, work)| format!("      run: tp.spin\n{fields}      config: {work}\n"));
  let manifest = manifest(&format!(
    "plugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n{first}    - name: s2\n{second}",
    fixture_url("test_plugin_spin.wasm")
  ));
  let options = PipelineOptions { offline: true, ..opts() };
  let engine = engine(CallLimits { cpu, elapsed: None });
  let (events, _unread) = event_channel();
  let cancel = CancellationToken::new();
  let pipeline = Pipeline::load(&engine, &manifest, options, &events, &cancel)
    .await
    .map_err(|e| e.to_string())?;
  within_limit(pipeline.run(events, cancel)).await.map_err(|e| e.to_string())
}

const RAISED: &str = "      cpuTimeLimit: 10m\n";

#[tokio::test]
async fn a_step_raises_the_cpu_time_limit_for_itself_alone() {
  let steps = [(RAISED, LONG_WORK), ("", LONG_WORK)];
  let error = run_steps(SHORT_CPU.cpu, steps).await.unwrap_err();
  assert!(error.contains("it reached its CPU time limit of 500ms"), "{error}");

  let steps = [(RAISED, LONG_WORK), ("", LITTLE_WORK)];
  assert!(run_steps(SHORT_CPU.cpu, steps).await.unwrap().successful);
}

#[tokio::test]
async fn a_plugin_that_reached_its_cpu_time_limit_is_not_used_again() {
  let lowered = "      cpuTimeLimit: 100ms\n      continueOnError: true\n";
  let steps = [(lowered, ENDLESS_WORK), ("", LITTLE_WORK)];
  let error = run_steps(CallLimits::default().cpu, steps).await.unwrap_err();
  assert_eq!(
    error,
    "pipeline execution failed: Plugin 'tp' unavailable after an earlier failure in this run."
  );
}

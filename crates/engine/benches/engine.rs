use std::hint::black_box;
use std::sync::Arc;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use moonlit_engine::engine::Engine;
use moonlit_engine::engine::config::EngineSettings;
use moonlit_engine::pipeline::config::{FilesystemAccess, Permissions, parse_config};
use moonlit_engine::plugin::host::{HostEventSink, NullSink, ReleaseContext, drive_relative, load_machine_trust};
use moonlit_engine::plugin::permissions::{DeclaredPermission, PermissionKind, uncovered_required};
use moonlit_engine::plugin::{Plugin, PluginInstanceConfig};
use tokio::runtime::Runtime;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/test_plugin.wasm");

const PDK_SAMPLE: &[u8] = include_bytes!("../tests/fixtures/pdk_sample.wasm");

const RELEASE_YML: &str = include_str!("fixtures/release.yml");

fn instance_config() -> PluginInstanceConfig {
  PluginInstanceConfig {
    working_directory: std::env::temp_dir(),
    permissions: Permissions::full_trust(),
    config_view: serde_json::json!({ "plugin": { "name": "test-plugin" } }),
    env_snapshot: vec![],
  }
}

fn engine() -> (Engine, tempfile::TempDir) {
  let cache = tempfile::tempdir().expect("cache dir");
  let engine = Engine::new(EngineSettings {
    cache_dir: Some(cache.path().to_path_buf()),
    ..EngineSettings::default()
  })
  .expect("engine");
  (engine, cache)
}

fn parse_release_config(c: &mut Criterion) {
  c.bench_function("parse_release_config", |b| {
    b.iter(|| parse_config(black_box(RELEASE_YML), "release.yml").expect("valid release.yml"));
  });
  let invalid = RELEASE_YML.replacen("condition:", "condition: [false] #", 1);
  c.bench_function("parse_release_config_wrong_shape", |b| {
    b.iter(|| parse_config(black_box(&invalid), "release.yml").expect_err("condition must be an expression"));
  });
}

fn load_plugin(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let sink: Arc<dyn HostEventSink> = Arc::new(NullSink);
  let plugin_config = serde_json::json!({});
  c.bench_function("load_plugin", |b| {
    b.iter_batched(
      instance_config,
      |cfg| {
        rt.block_on(async {
          let mut instance = Plugin::instantiate(&engine, black_box(FIXTURE), cfg, sink.clone())
            .await
            .expect("instantiate");
          instance.init(&plugin_config).await.expect("init");
          let middlewares = instance.list_middlewares().await.expect("list middlewares");
          (instance, middlewares)
        })
      },
      BatchSize::PerIteration,
    );
  });
}

fn execute_middleware(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let context = ReleaseContext {
    working_directory: "/work".to_string(),
    step_name: "compile".to_string(),
  };
  let cases = [
    (
      "execute_middleware",
      FIXTURE,
      "log-and-output",
      serde_json::json!({ "name": "acme-service", "version": "1.4.0" }),
    ),
    (
      "execute_pdk_sample",
      PDK_SAMPLE,
      "echo",
      serde_json::json!({ "times": "3", "label": "hi" }),
    ),
  ];
  for (name, component, middleware, config) in cases {
    let mut instance = rt
      .block_on(Plugin::instantiate(&engine, component, instance_config(), Arc::new(NullSink)))
      .expect("instantiate");
    rt.block_on(instance.init(&serde_json::json!({}))).expect("init");
    c.bench_function(name, |b| {
      b.iter_batched(
        || context.clone(),
        |ctx| {
          let result = rt
            .block_on(instance.execute(middleware, ctx, black_box(&config)))
            .expect("execute");
          assert!(result.successful, "{:?}", result.error_message);
          result
        },
        BatchSize::SmallInput,
      );
    });
  }
}

fn plugin_http_get(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let server = rt.block_on(async {
    let server = MockServer::builder().disable_request_recording().start().await;
    Mock::given(method("GET"))
      .respond_with(ResponseTemplate::new(200))
      .mount(&server)
      .await;
    server
  });
  let mut instance = rt
    .block_on(Plugin::instantiate(&engine, FIXTURE, instance_config(), Arc::new(NullSink)))
    .expect("instantiate");
  rt.block_on(instance.init(&serde_json::json!({}))).expect("init");
  let config = serde_json::json!({ "scheme": "http", "authority": server.address().to_string(), "path": "/" });
  let context = ReleaseContext {
    working_directory: "/work".to_string(),
    step_name: "fetch".to_string(),
  };
  c.bench_function("plugin_http_get", |b| {
    b.iter_batched(
      || context.clone(),
      |ctx| {
        let result = rt
          .block_on(instance.execute("http-get", ctx, black_box(&config)))
          .expect("execute");
        assert!(result.successful, "{:?}", result.error_message);
        result
      },
      BatchSize::SmallInput,
    );
  });
}

/// Loads the certificates of the machine it runs on, so compare its results only on one machine.
fn load_machine_certificates(c: &mut Criterion) {
  c.bench_function("load_machine_certificates", |b| {
    b.iter(|| load_machine_trust().expect("the machine has certificate authorities"));
  });
}

fn declaration(kind: PermissionKind, values: &[&str], optional: bool) -> DeclaredPermission {
  DeclaredPermission {
    kind,
    values: values.iter().map(|v| (*v).to_string()).collect(),
    reason: "benchmark".to_string(),
    optional,
  }
}

fn check_grants(c: &mut Criterion) {
  let declared = vec![
    declaration(PermissionKind::Network, &["api.github.com", "uploads.github.com"], false),
    declaration(PermissionKind::Exec, &["git", "gh"], true),
    declaration(PermissionKind::Env, &["GITHUB_TOKEN", "GITHUB_REF", "CI"], false),
    declaration(PermissionKind::FilesystemRead, &[], false),
    declaration(PermissionKind::FilesystemWrite, &[], true),
  ];
  let granted = Permissions {
    network: vec!["*.github.com".to_string(), "ghcr.io".to_string()],
    exec: vec!["git".to_string()],
    env: vec!["GITHUB_*".to_string(), "CI".to_string(), "RUNNER_*".to_string()],
    filesystem: FilesystemAccess::ReadOnly,
  };
  c.bench_function("check_grants", |b| {
    b.iter(|| uncovered_required(black_box(&declared), black_box(&granted)).len());
  });
}

/// How many of a name, a drive-relative and a rooted program `drive_relative` flags, as Windows and as another host.
fn drive_relative_hits() -> usize {
  ["git", "C:tool.exe", "C:\\tools\\git.exe"]
    .into_iter()
    .map(|program| {
      usize::from(drive_relative(black_box(program), true)) + usize::from(drive_relative(black_box(program), false))
    })
    .sum()
}

fn exec_program_checks(c: &mut Criterion) {
  assert_eq!(drive_relative_hits(), 1, "only C:tool.exe, and only as Windows");
  c.bench_function("exec_program_checks", |b| b.iter(drive_relative_hits));
}

criterion_group!(
  benches,
  parse_release_config,
  load_plugin,
  execute_middleware,
  plugin_http_get,
  load_machine_certificates,
  check_grants,
  exec_program_checks
);
criterion_main!(benches);

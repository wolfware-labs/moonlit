use std::fmt::Write;
use std::hint::black_box;
use std::sync::Arc;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use moonlit_engine::engine::Engine;
use moonlit_engine::engine::config::EngineSettings;
use moonlit_engine::logging::LogLevel;
use moonlit_engine::pipeline::config::{FilesystemAccess, Permissions, parse_config};
use moonlit_engine::pipeline::manifest::PipelineManifest;
use moonlit_engine::pipeline::{EventReceiver, Pipeline, PipelineOptions, event_channel};
use moonlit_engine::plugin::host::{HostEventSink, NullSink, ReleaseContext, drive_relative};
use moonlit_engine::plugin::permissions::{DeclaredPermission, PermissionKind, uncovered_required};
use moonlit_engine::plugin::{Plugin, PluginInstanceConfig};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/test_plugin.wasm");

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
  let mut instance = rt
    .block_on(Plugin::instantiate(&engine, FIXTURE, instance_config(), Arc::new(NullSink)))
    .expect("instantiate");
  rt.block_on(instance.init(&serde_json::json!({}))).expect("init");
  let step_config = serde_json::json!({ "name": "acme-service", "version": "1.4.0" });
  let context = ReleaseContext {
    working_directory: "/work".to_string(),
    step_name: "compile".to_string(),
  };
  c.bench_function("execute_middleware", |b| {
    b.iter_batched(
      || context.clone(),
      |ctx| {
        rt.block_on(instance.execute("log-and-output", ctx, black_box(&step_config)))
          .expect("execute")
      },
      BatchSize::SmallInput,
    );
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

/// Reads every event on a thread of its own, as the CLI does, and returns how many there were.
fn count_events(rt: &Runtime, mut events: EventReceiver) -> JoinHandle<usize> {
  rt.spawn_blocking(move || {
    let mut read = 0;
    while events.blocking_recv().is_some() {
      read += 1;
    }
    read
  })
}

/// Sends more than a full backlog of log lines through a plugin's sink while a second thread reads them.
fn deliver_log_lines(c: &mut Criterion) {
  const LINES: usize = 2000;
  let rt = Runtime::new().expect("tokio runtime");
  let line = "x".repeat(100);
  c.bench_function("deliver_log_lines", |b| {
    b.iter(|| {
      let (sender, receiver) = event_channel();
      let reader = count_events(&rt, receiver);
      rt.block_on(async {
        let sink: Arc<dyn HostEventSink> = Arc::new(sender);
        for _ in 0..LINES {
          sink.log("compile", LogLevel::Info, black_box(&line));
          sink.ready().await;
        }
        drop(sink);
        assert_eq!(reader.await.expect("reader"), LINES);
      });
    });
  });
}

fn pipeline_manifest(steps: usize) -> PipelineManifest {
  let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/test_plugin.wasm");
  let mut content = format!(
    "plugins:\n  - name: tp\n    url: file://{fixture}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n"
  );
  for n in 0..steps {
    writeln!(content, "    - name: s{n}\n      run: tp.log-and-output").expect("writing to a String");
  }
  PipelineManifest {
    working_dir: std::env::temp_dir(),
    file_name: "release.yml".to_string(),
    content,
  }
}

fn pipeline_options() -> PipelineOptions {
  PipelineOptions {
    stages_filter: vec![],
    cli_args: vec![],
    step_timeout: None,
    offline: true,
  }
}

fn load_pipeline(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let manifest = pipeline_manifest(1);
  c.bench_function("load_pipeline", |b| {
    b.iter_batched(
      event_channel,
      |(sender, receiver)| {
        let reader = count_events(&rt, receiver);
        let pipeline = rt
          .block_on(Pipeline::load(&engine, &manifest, pipeline_options(), &sender))
          .unwrap_or_else(|e| panic!("load: {e}"));
        drop(pipeline);
        drop(sender);
        rt.block_on(reader).expect("reader")
      },
      BatchSize::PerIteration,
    );
  });
}

fn run_pipeline(c: &mut Criterion) {
  const STEPS: usize = 50;
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let manifest = pipeline_manifest(STEPS);
  c.bench_function("run_pipeline", |b| {
    b.iter_batched(
      || {
        let (sender, receiver) = event_channel();
        let reader = count_events(&rt, receiver);
        let pipeline = rt
          .block_on(Pipeline::load(&engine, &manifest, pipeline_options(), &sender))
          .unwrap_or_else(|e| panic!("load: {e}"));
        (pipeline, sender, reader)
      },
      |(pipeline, sender, reader)| {
        rt.block_on(pipeline.run(sender, CancellationToken::new())).expect("run");
        assert!(rt.block_on(reader).expect("reader") >= STEPS * 4);
      },
      BatchSize::PerIteration,
    );
  });
}

criterion_group!(
  benches,
  parse_release_config,
  load_plugin,
  execute_middleware,
  check_grants,
  exec_program_checks,
  deliver_log_lines,
  load_pipeline,
  run_pipeline
);
criterion_main!(benches);

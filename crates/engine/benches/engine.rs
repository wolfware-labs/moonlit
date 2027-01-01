use std::fmt::Write;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use criterion::{BatchSize, Criterion, SamplingMode, criterion_group, criterion_main};
use moonlit_engine::engine::config::EngineSettings;
use moonlit_engine::engine::{CallLimits, Engine};
use moonlit_engine::https;
use moonlit_engine::logging::LogLevel;
use moonlit_engine::pipeline::config::{FilesystemAccess, Permissions, parse_config};
use moonlit_engine::pipeline::manifest::PipelineManifest;
use moonlit_engine::pipeline::{EventReceiver, Pipeline, PipelineEvent, PipelineOptions, event_channel};
use moonlit_engine::plugin::host::{HostEventSink, NullSink, ReleaseContext, drive_relative, load_machine_trust};
use moonlit_engine::plugin::permissions::{DeclaredPermission, PermissionKind, uncovered_required};
use moonlit_engine::plugin::publish::{PluginArtifact, PluginArtifactMetadata, new_push_client};
use moonlit_engine::plugin::world::{PLUGIN_WORLD, check, supports};
use moonlit_engine::plugin::{Plugin, PluginInstance, PluginInstanceConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/test_plugin.wasm");

const PDK_SAMPLE: &[u8] = include_bytes!("../tests/fixtures/pdk_sample.wasm");

const SPIN: &[u8] = include_bytes!("../tests/fixtures/test_plugin_spin.wasm");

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
  engine_with(CallLimits::default())
}

fn engine_with(call_limits: CallLimits) -> (Engine, tempfile::TempDir) {
  let cache = tempfile::tempdir().expect("cache dir");
  let engine = Engine::new(EngineSettings {
    cache_dir: Some(cache.path().to_path_buf()),
    call_limits,
    ..EngineSettings::default()
  })
  .expect("engine");
  (engine, cache)
}

fn release_context(step_name: &str) -> ReleaseContext {
  ReleaseContext {
    working_directory: "/work".to_string(),
    step_name: step_name.to_string(),
  }
}

fn parse_release_config(c: &mut Criterion) {
  c.bench_function("parse_release_config", |b| {
    b.iter(|| parse_config(black_box(RELEASE_YML), "release.yml").expect("valid release.yml"));
  });
  let invalid = RELEASE_YML.replacen("condition:", "condition: [false] #", 1);
  c.bench_function("parse_release_config_wrong_shape", |b| {
    b.iter(|| parse_config(black_box(&invalid), "release.yml").expect_err("condition must be an expression"));
  });
  let invalid = RELEASE_YML.replacen("cpuTimeLimit: 20m", "cpuTimeLimit: soon", 1);
  let error = parse_config(&invalid, "release.yml").expect_err("the limit is no duration");
  assert!(
    error.message().starts_with("Invalid cpuTimeLimit value: soon."),
    "{}",
    error.message()
  );
  c.bench_function("parse_release_config_invalid_cpu_time_limit", |b| {
    b.iter(|| parse_config(black_box(&invalid), "release.yml").expect_err("the limit is no duration"));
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
  let context = release_context("compile");
  let cases = [
    (
      "execute_middleware",
      FIXTURE,
      "log-and-output",
      serde_json::json!({ "name": "acme-service", "version": "1.4.0" }),
    ),
    ("run_program", FIXTURE, "run-process", serde_json::json!({})),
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
    let mut execute = |ctx| {
      let result = rt
        .block_on(instance.execute(middleware, ctx, black_box(&config)))
        .expect("execute");
      assert!(result.successful, "{:?}", result.error_message);
      result
    };
    if name == "execute_pdk_sample" {
      let result = execute(context.clone());
      assert_eq!(result.warnings, ["sample warning"]);
      let output: std::collections::HashMap<_, _> = result.output.into_iter().collect();
      assert_eq!(output["times"], 3);
      assert_eq!(output["label"], "hi");
      assert_eq!(output["step"], context.step_name);
      assert_eq!(output["plugin_name"], "test-plugin");
    }
    c.bench_function(name, |b| {
      b.iter_batched(|| context.clone(), &mut execute, BatchSize::SmallInput);
    });
  }
}

fn pdk_failed_step(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let mut instance = rt
    .block_on(Plugin::instantiate(
      &engine,
      PDK_SAMPLE,
      instance_config(),
      Arc::new(NullSink),
    ))
    .expect("instantiate");
  rt.block_on(instance.init(&serde_json::json!({}))).expect("init");
  let mut group = c.benchmark_group("pdk_failed_step");
  for (name, step, config, expected) in [
    ("literal", "fail", serde_json::json!({}), "intentional failure"),
    (
      "config_error",
      "fail",
      serde_json::json!({ "label": "[]" }),
      "config error: expected object, got []",
    ),
    (
      "invalid_input",
      "echo",
      serde_json::json!([]),
      "invalid input for `echo`: config error: expected object, got []",
    ),
  ] {
    let context = release_context(step);
    let mut execute = |ctx| rt.block_on(instance.execute(step, ctx, black_box(&config))).expect("execute");
    let result = execute(context.clone());
    assert!(!result.successful);
    assert_eq!(result.error_message.as_deref(), Some(expected));
    assert!(result.output.is_empty());
    assert!(result.warnings.is_empty());

    group.bench_function(name, |b| {
      b.iter_batched(|| context.clone(), &mut execute, BatchSize::SmallInput);
    });
  }
}

fn pdk_file_path(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let root = tempfile::tempdir().expect("working directory");
  std::fs::write(root.path().join("inside.txt"), "inside").expect("write fixture");
  let config = PluginInstanceConfig {
    working_directory: root.path().to_path_buf(),
    permissions: Permissions {
      filesystem: FilesystemAccess::ReadOnly,
      ..Permissions::deny()
    },
    config_view: serde_json::json!({}),
    env_snapshot: vec![],
  };
  let mut instance = rt
    .block_on(Plugin::instantiate(&engine, PDK_SAMPLE, config, Arc::new(NullSink)))
    .expect("instantiate");
  rt.block_on(instance.init(&serde_json::json!({}))).expect("init");
  let context = release_context("read");
  let valid = serde_json::json!({ "path": "inside.txt" });
  let invalid = serde_json::json!({ "path": "../inside.txt" });
  let mut execute = |ctx, input: &serde_json::Value| {
    rt.block_on(instance.execute("read-file", ctx, black_box(input)))
      .expect("execute")
  };

  let read = execute(context.clone(), &valid);
  assert!(read.successful, "{read:?}");
  let output: std::collections::HashMap<_, _> = read.output.into_iter().collect();
  assert_eq!(output["path"], "inside.txt");
  assert_eq!(output["text"], "inside");
  assert_eq!(output["working_dir"], context.working_directory);
  let refused = execute(context.clone(), &invalid);
  assert!(!refused.successful);
  assert_eq!(
    refused.error_message.as_deref(),
    Some("file path must not contain a parent segment")
  );
  assert!(refused.output.is_empty());

  let mut group = c.benchmark_group("pdk_file_path");
  for (name, input) in [("read", &valid), ("refused", &invalid)] {
    group.bench_function(name, |b| {
      b.iter_batched(|| context.clone(), |ctx| execute(ctx, input), BatchSize::SmallInput);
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
  let context = release_context("fetch");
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

fn pdk_http_post(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let mut instance = rt
    .block_on(Plugin::instantiate(
      &engine,
      PDK_SAMPLE,
      instance_config(),
      Arc::new(NullSink),
    ))
    .expect("instantiate");
  rt.block_on(instance.init(&serde_json::json!({}))).expect("init");
  let context = ReleaseContext {
    working_directory: "/work".to_string(),
    step_name: "post".to_string(),
  };
  let mut group = c.benchmark_group("pdk_http_post");
  for (name, size, timeout_ms, sampling) in [
    ("4_kib", 4096, None, SamplingMode::Linear),
    ("8_mib", 8 * 1024 * 1024, Some(60_000), SamplingMode::Auto),
  ] {
    let server = rt.block_on(async {
      let server = MockServer::builder().disable_request_recording().start().await;
      Mock::given(method("POST"))
        .and(move |request: &wiremock::Request| request.body.len() == size)
        .respond_with(ResponseTemplate::new(201))
        .mount(&server)
        .await;
      server
    });
    let mut config = serde_json::json!({ "url": format!("{}/upload", server.uri()), "size": size });
    if let Some(ms) = timeout_ms {
      config["timeoutMs"] = serde_json::json!(ms);
    }
    group.sampling_mode(sampling);
    group.bench_function(name, |b| {
      b.iter_batched(
        || context.clone(),
        |ctx| {
          let result = rt
            .block_on(instance.execute("http-post", ctx, black_box(&config)))
            .expect("execute");
          assert!(result.successful, "{:?}", result.error_message);
          assert!(result.output.iter().any(|(key, value)| key == "status" && value == 201));
          result
        },
        BatchSize::SmallInput,
      );
    });
  }

  let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).expect("listen");
  let url = format!("http://{}/upload", listener.local_addr().expect("local address"));
  rt.spawn(async move {
    let mut request = [0; 4096];
    while let Ok((mut stream, _)) = listener.accept().await {
      if matches!(stream.read(&mut request).await, Ok(1..)) {
        let _ = stream
          .write_all(b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 9\r\n\r\ntoo")
          .await;
      }
    }
  });
  group.sampling_mode(SamplingMode::Linear);
  for (name, config, expected) in [
    (
      "wrong_length",
      serde_json::json!({ "url": url, "size": 5000, "declaredLength": 100 }),
      "content-length is 100, but the body has 5000 bytes",
    ),
    (
      "cut_answer",
      serde_json::json!({ "url": url, "size": 0 }),
      "body read: hyper error: error reading a body from connection",
    ),
  ] {
    group.bench_function(name, |b| {
      b.iter_batched(
        || context.clone(),
        |ctx| {
          let result = rt
            .block_on(instance.execute("http-post", ctx, black_box(&config)))
            .expect("execute");
          assert!(!result.successful, "{result:?}");
          let message = result.error_message.as_deref().expect("failure message");
          assert!(message.contains(expected), "{message}");
          result
        },
        BatchSize::SmallInput,
      );
    });
  }
  group.finish();
}

/// A call long enough to give its thread back a few times.
fn compute_in_plugin(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let mut instance = rt
    .block_on(Plugin::instantiate(&engine, SPIN, instance_config(), Arc::new(NullSink)))
    .expect("instantiate");
  let config = serde_json::json!({ "rounds": "20000000" });
  let context = release_context("compute");
  c.bench_function("compute_in_plugin", |b| {
    b.iter_batched(
      || context.clone(),
      |ctx| {
        let result = rt
          .block_on(instance.execute("spin", ctx, black_box(&config)))
          .expect("execute");
        assert!(result.successful, "{:?}", result.error_message);
        result
      },
      BatchSize::PerIteration,
    );
  });
}

/// Most of the measured time is the limit itself and the wait for the next tick. An instance that reached its limit
/// cannot be used again, so each call gets a new one.
fn stop_at_cpu_time_limit(c: &mut Criterion) {
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let endless = serde_json::json!({});
  let load = || {
    let mut instance = rt
      .block_on(Plugin::instantiate(&engine, SPIN, instance_config(), Arc::new(NullSink)))
      .expect("instantiate");
    instance.set_cpu_time_limit(Duration::from_millis(20));
    instance
  };
  let stop = |mut instance: PluginInstance| {
    let error = rt
      .block_on(instance.execute("spin", release_context("compute"), black_box(&endless)))
      .expect_err("the plugin never returns");
    (instance, error)
  };
  let (_, error) = stop(load());
  assert!(error.to_string().contains("it reached its CPU time limit of 20ms"), "{error}");
  c.bench_function("stop_at_cpu_time_limit", |b| {
    b.iter_batched(load, stop, BatchSize::PerIteration);
  });
}

/// The paused clock jumps to the limit as soon as the plugin waits, so only the work around the wait is measured.
fn stop_at_elapsed_limit(c: &mut Criterion) {
  let rt = Builder::new_current_thread()
    .enable_all()
    .start_paused(true)
    .build()
    .expect("tokio runtime");
  let (engine, _cache) = engine_with(CallLimits {
    elapsed: Some(Duration::from_secs(5)),
    ..CallLimits::default()
  });
  let config = serde_json::json!({ "ms": "600000" });
  let load = || {
    rt.block_on(Plugin::instantiate(&engine, FIXTURE, instance_config(), Arc::new(NullSink)))
      .expect("instantiate")
  };
  let stop = |mut instance: PluginInstance| {
    let error = rt
      .block_on(instance.execute("sleep", release_context("wait"), black_box(&config)))
      .expect_err("the plugin sleeps past the limit");
    (instance, error)
  };
  let (_, error) = stop(load());
  assert!(error.to_string().contains("it did not finish within 5s"), "{error}");
  c.bench_function("stop_at_elapsed_limit", |b| {
    b.iter_batched(load, stop, BatchSize::PerIteration);
  });
}

/// Loads the certificates of the machine it runs on, so compare its results only on one machine.
fn load_machine_certificates(c: &mut Criterion) {
  c.bench_function("load_machine_certificates", |b| {
    b.iter(|| load_machine_trust().expect("the machine has certificate authorities"));
  });
}

#[derive(Debug, thiserror::Error)]
#[error("builder error")]
struct BuildError(#[source] std::io::Error);

/// The message of a command that could not build its HTTP client, from an error nested as reqwest nests it.
fn explain_missing_certificates(c: &mut Criterion) {
  let error = BuildError(std::io::Error::other("No CA certificates were loaded from the system"));
  let explain = || https::unavailable(black_box(&error));
  assert!(explain().contains("No CA certificates"));
  c.bench_function("explain_missing_certificates", |b| b.iter(explain));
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

/// The contract check of a load, then the same rule on the contract names a registry reports.
fn check_plugin_contract(c: &mut Criterion) {
  let checked = || check(black_box(FIXTURE));
  assert!(checked().is_ok_and(|world| supports(&world)));
  c.bench_function("check_plugin_contract", |b| b.iter(checked));

  let reported = [PLUGIN_WORLD, "moonlit:plugin@0.3.0", "moonlit:plugin@99.0.0", "unknown"];
  let supported = || reported.into_iter().filter(|world| supports(black_box(world))).count();
  assert_eq!(supported(), 1);
  c.bench_function("supports_plugin_contract", |b| b.iter(supported));
}

fn assemble_plugin_artifact(c: &mut Criterion) {
  let meta = PluginArtifactMetadata {
    plugin_name: "test-plugin".to_string(),
    version: "0.1.0".to_string(),
    description: "benchmark".to_string(),
    source: Some("https://example.com/test-plugin".to_string()),
    licenses: Some("MIT".to_string()),
    middlewares: vec!["log-and-output".to_string(), "run-process".to_string()],
    sdk_version: Some("0.3.0".to_string()),
    permissions: vec![declaration(PermissionKind::Network, &["api.example.com"], false)],
  };
  let assemble = || PluginArtifact::assemble(black_box(FIXTURE), black_box(&meta));
  assert!(assemble().is_ok());
  c.bench_function("assemble_plugin_artifact", |b| b.iter(assemble));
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

/// Builds the client of `moonlit plugin publish`. Reads the certificates of the machine it runs on, so compare its
/// results only on one machine.
fn build_push_client(c: &mut Criterion) {
  c.bench_function("build_push_client", |b| {
    b.iter(|| new_push_client().unwrap_or_else(|e| panic!("push client: {e}")));
  });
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

/// A release file with one plugin, the fixture `component`, and the given steps.
fn release_file(component: &str, steps: &str) -> PipelineManifest {
  let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
  PipelineManifest {
    working_dir: std::env::temp_dir(),
    file_name: "release.yml".to_string(),
    content: format!(
      "plugins:\n  - name: tp\n    url: file://{fixtures}/{component}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n{steps}"
    ),
  }
}

/// A release file of short steps, each with `fields` added.
fn pipeline_manifest(steps: usize, fields: &str) -> PipelineManifest {
  let mut content = String::new();
  for n in 0..steps {
    writeln!(content, "    - name: s{n}\n      run: tp.log-and-output{fields}").expect("writing to a String");
  }
  release_file("test_plugin.wasm", &content)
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
  let manifest = pipeline_manifest(1, "");
  c.bench_function("load_pipeline", |b| {
    b.iter_batched(
      event_channel,
      |(sender, receiver)| {
        let reader = count_events(&rt, receiver);
        let pipeline = rt
          .block_on(Pipeline::load(
            &engine,
            &manifest,
            pipeline_options(),
            &sender,
            &CancellationToken::new(),
          ))
          .unwrap_or_else(|e| panic!("load: {e}"));
        drop(pipeline);
        drop(sender);
        rt.block_on(reader).expect("reader")
      },
      BatchSize::PerIteration,
    );
  });
}

fn cancel_load(c: &mut Criterion) {
  const LOGGED: usize = 5000;
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/test_plugin_logs.wasm");
  let filler = "x".repeat(1024 * 1024);
  c.bench_function("cancel_load", |b| {
    b.iter_batched(
      || {
        let manifest = PipelineManifest {
          working_dir: std::env::temp_dir(),
          file_name: "release.yml".to_string(),
          content: format!(
            "plugins:\n  - name: tp\n    url: file://{fixture}\n    permissions:\n      network: [api.example.com]\n    config:\n      logLines: '{LOGGED}'\nstages:\n  build:\n    - name: s1\n      run: tp.log-lines\n"
          ),
        };
        let (sender, mut receiver) = event_channel();
        let sink = sender.clone();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let engine = engine.clone();
        let load = rt.spawn(async move { Pipeline::load(&engine, &manifest, pipeline_options(), &sender, &token).await });
        rt.block_on(async {
          tokio::time::timeout(Duration::from_secs(30), async {
            loop {
              let event = receiver.recv().await.expect("event");
              if matches!(event, PipelineEvent::StepLog { .. }) {
                break;
              }
            }
          })
          .await
          .expect("the plugin logs while loading");
        });
        sink.log("filler", LogLevel::Info, &filler);
        (cancel, load, receiver)
      },
      |(cancel, load, receiver)| {
        cancel.cancel();
        assert!(rt.block_on(load).expect("load task").is_err());
        receiver
      },
      BatchSize::PerIteration,
    );
  });
}

/// Why a run fails whose only step computes forever under a limit of its own.
fn step_limit_error(rt: &Runtime, engine: &Engine) -> String {
  let step = "    - name: s1\n      run: tp.spin\n      cpuTimeLimit: 20ms\n";
  let manifest = release_file("test_plugin_spin.wasm", step);
  let (sender, _unread) = event_channel();
  let cancel = CancellationToken::new();
  let pipeline = rt
    .block_on(Pipeline::load(engine, &manifest, pipeline_options(), &sender, &cancel))
    .unwrap_or_else(|e| panic!("load: {e}"));
  rt.block_on(pipeline.run(sender, cancel))
    .expect_err("the step never returns")
    .to_string()
}

fn run_pipeline(c: &mut Criterion) {
  const STEPS: usize = 50;
  let rt = Runtime::new().expect("tokio runtime");
  let (engine, _cache) = engine();
  let error = step_limit_error(&rt, &engine);
  assert!(error.contains("it reached its CPU time limit of 20ms"), "{error}");
  for (name, fields) in [
    ("run_pipeline", ""),
    ("run_pipeline_with_step_limits", "\n      cpuTimeLimit: 20m"),
  ] {
    let manifest = pipeline_manifest(STEPS, fields);
    c.bench_function(name, |b| {
      b.iter_batched(
        || {
          let (sender, receiver) = event_channel();
          let reader = count_events(&rt, receiver);
          let pipeline = rt
            .block_on(Pipeline::load(
              &engine,
              &manifest,
              pipeline_options(),
              &sender,
              &CancellationToken::new(),
            ))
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
}

criterion_group!(
  benches,
  parse_release_config,
  load_plugin,
  execute_middleware,
  pdk_failed_step,
  pdk_file_path,
  compute_in_plugin,
  stop_at_cpu_time_limit,
  stop_at_elapsed_limit,
  plugin_http_get,
  pdk_http_post,
  load_machine_certificates,
  explain_missing_certificates,
  check_grants,
  check_plugin_contract,
  assemble_plugin_artifact,
  build_push_client,
  exec_program_checks,
  deliver_log_lines,
  load_pipeline,
  cancel_load,
  run_pipeline
);
criterion_main!(benches);

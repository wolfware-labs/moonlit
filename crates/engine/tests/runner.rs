#[path = "support/drain.rs"]
mod drain;
#[path = "support/pipeline.rs"]
mod pipeline;
#[path = "support/within.rs"]
mod within;

use std::time::Duration;

use drain::drain;
use moonlit_engine::engine::Engine;
use moonlit_engine::engine::config::EngineSettings;
use moonlit_engine::logging::LogLevel;
use moonlit_engine::pipeline::{
  EventReceiver, EventSender, Pipeline, PipelineError, PipelineEvent, PipelineOptions, PipelineSummary, event_channel,
};
use moonlit_engine::plugin::host::HostEventSink;
use moonlit_engine::plugin::publish::PLUGIN_WORLD;
use moonlit_engine::plugin::world::{check, contract_version};
use pipeline::{fixture_url, manifest, opts};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use within::{within, within_limit};

async fn load_and_run(yaml: &str, o: PipelineOptions) -> (Result<PipelineSummary, PipelineError>, Vec<PipelineEvent>) {
  let eng = Engine::new(EngineSettings::default()).unwrap();
  let (tx, mut rx) = event_channel();
  let pipeline = Pipeline::load(&eng, &manifest(yaml), o, &tx, &CancellationToken::new())
    .await
    .expect("load ok");
  let result = within_limit(pipeline.run(tx, CancellationToken::new())).await;
  let events = drain(&mut rx);
  (result, events)
}

#[tokio::test(flavor = "multi_thread")]
async fn happy_path_runs_step_and_emits_events() {
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.log-and-output\n",
    fixture_url("test_plugin.wasm")
  );
  let (result, events) = load_and_run(&yaml, opts()).await;
  let summary = result.expect("run ok");
  assert!(summary.successful);
  assert_eq!(summary.steps.len(), 1);
  assert!(summary.steps[0].successful);

  let has = |pred: &dyn Fn(&PipelineEvent) -> bool| events.iter().any(pred);
  assert!(has(&|e| matches!(e, PipelineEvent::StepStarted { name, .. } if name == "s1")));
  assert!(has(
    &|e| matches!(e, PipelineEvent::StepFinished { step, .. } if step == "s1")
  ));
  assert!(has(&|e| matches!(e, PipelineEvent::PipelineFinished { .. })));
}

/// `test_plugin_v0_4.wasm` is never rebuilt, so it stays on the oldest contract this engine loads.
#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_on_the_oldest_supported_contract_runs() {
  let plugin = pipeline::fixture("test_plugin_v0_4.wasm");
  let newest = contract_version(PLUGIN_WORLD).unwrap();
  let oldest = format!("moonlit:plugin@{}.{}.0", newest.major, newest.minor);
  assert_eq!(check(&std::fs::read(&plugin).unwrap()).unwrap(), oldest);

  let yaml = format!(
    "name: d\nplugins:\n  - name: old\n    url: file://{}\n    permissions:\n      network: [api.example.com]\n      exec: [echo, sh]\nstages:\n  build:\n    - name: host\n      run: old.log-and-output\n    - name: run\n      run: old.run-process\n    - name: spawn\n      run: old.spawn-stream\n",
    plugin.display()
  );
  let (result, events) = load_and_run(&yaml, opts()).await;

  let summary = result.expect("run ok");
  assert!(summary.successful);
  let steps: Vec<&str> = summary.steps.iter().map(|step| step.name.as_str()).collect();
  assert_eq!(steps, ["host", "run", "spawn"]);
  assert!(
    events
      .iter()
      .any(|event| matches!(event, PipelineEvent::StepLog { step, message, .. } if step == "host" && message.starts_with("executing in "))),
    "the plugin's log line must arrive: {events:?}"
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn falsy_condition_skips_the_step() {
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.log-and-output\n      condition: \"false\"\n",
    fixture_url("test_plugin.wasm")
  );
  let (result, events) = load_and_run(&yaml, opts()).await;
  let summary = result.expect("run ok");
  assert!(summary.successful);
  assert!(summary.steps[0].skipped);
  assert!(
    events
      .iter()
      .any(|e| matches!(e, PipelineEvent::StepSkipped { step, .. } if step == "s1"))
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn step_output_is_visible_to_a_later_condition() {
  // s1 (log-and-output) emits output "step" == "s1"; s2's condition reads it.
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.log-and-output\n    - name: s2\n      run: tp.log-and-output\n      condition: \"output.s1.step == 's1'\"\n",
    url = fixture_url("test_plugin.wasm")
  );
  let (result, _events) = load_and_run(&yaml, opts()).await;
  let summary = result.expect("run ok");
  assert!(summary.successful);
  assert_eq!(summary.steps.len(), 2);
  assert!(!summary.steps[1].skipped, "s2 condition must resolve true from s1 output");
}

#[tokio::test(flavor = "multi_thread")]
async fn failing_step_without_continue_on_error_stops_with_exit_4() {
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.fail\n    - name: s2\n      run: tp.log-and-output\n",
    url = fixture_url("test_plugin.wasm")
  );
  let (result, _events) = load_and_run(&yaml, opts()).await;
  let Err(err) = result else {
    panic!("must fail");
  };
  assert_eq!(err.exit_code(), 4);
  match err {
    PipelineError::Execution(msg) => {
      assert_eq!(msg, "An error occurred while executing middleware fail: intentional failure");
    }
    other => panic!("expected Execution, got {other:?}"),
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn continue_on_error_runs_past_a_failure_but_reports_unsuccessful() {
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.fail\n      continueOnError: \"true\"\n    - name: s2\n      run: tp.log-and-output\n",
    url = fixture_url("test_plugin.wasm")
  );
  let (result, _events) = load_and_run(&yaml, opts()).await;
  let summary = result.expect("run reaches the end");
  assert!(
    !summary.successful,
    "a swallowed failure still marks the pipeline unsuccessful"
  );
  assert_eq!(summary.steps.len(), 2);
  assert!(!summary.steps[0].successful);
  assert!(summary.steps[1].successful);
}

#[tokio::test(flavor = "multi_thread")]
async fn trap_poisons_its_plugin_but_pipeline_continues_on_others() {
  // a.boom traps (continueOnError) -> plugin `a` poisoned for the rest of the run.
  // b.log-and-output runs normally (different plugin). a.log-and-output fails fast (a is dead).
  let url = fixture_url("test_plugin.wasm");
  let yaml = format!(
    "name: d\nplugins:\n  - name: a\n    url: {url}\n    permissions:\n      network: [api.example.com]\n  - name: b\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: a.boom\n      continueOnError: \"true\"\n    - name: s2\n      run: b.log-and-output\n    - name: s3\n      run: a.log-and-output\n      continueOnError: \"true\"\n"
  );
  let (result, _events) = load_and_run(&yaml, opts()).await;
  let summary = result.expect("run reaches the end (continueOnError past the trap)");
  assert!(!summary.successful);
  assert_eq!(summary.steps.len(), 3, "pipeline continued through all three steps");
  assert!(!summary.steps[0].successful, "trapped step recorded failed");
  assert!(summary.steps[1].successful, "step on the un-poisoned plugin b runs normally");
  assert!(!summary.steps[2].successful, "step on the poisoned plugin a fails fast");
  assert!(
    summary.steps[2]
      .error_message
      .as_deref()
      .unwrap_or_default()
      .contains("unavailable after an earlier failure"),
    "poisoned-plugin step carries the clear message"
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn non_trap_execute_error_does_not_poison_the_plugin() {
  // bad-output returns successful=true but an invalid-JSON output value -> host BadJson error.
  // The wasm Store is NOT trapped, so a later step on the SAME plugin must still run.
  let url = fixture_url("test_plugin.wasm");
  let yaml = format!(
    "name: d\nplugins:\n  - name: a\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: a.bad-output\n      continueOnError: \"true\"\n    - name: s2\n      run: a.log-and-output\n"
  );
  let (result, _events) = load_and_run(&yaml, opts()).await;
  let summary = result.expect("run reaches the end");
  assert!(!summary.successful, "s1 failed (bad JSON output)");
  assert!(!summary.steps[0].successful);
  assert!(
    summary.steps[1].successful,
    "plugin a is NOT poisoned by a non-trap error; s2 runs"
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicate_output_key_fails_the_step() {
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.dup-output\n",
    url = fixture_url("test_plugin.wasm")
  );
  let (result, _events) = load_and_run(&yaml, opts()).await;
  let Err(err) = result else {
    panic!("must fail");
  };
  match err {
    PipelineError::Execution(msg) => assert!(msg.contains("Key 'k' already exists"), "got {msg}"),
    other => panic!("expected Execution, got {other:?}"),
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn halt_if_true_stops_cleanly_and_is_successful() {
  // s1 emits output "step"=="s1"; haltIf true → halt after s1; s2 never runs.
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.log-and-output\n      haltIf: \"output.s1.step == 's1'\"\n    - name: s2\n      run: tp.log-and-output\n",
    url = fixture_url("test_plugin.wasm")
  );
  let (result, events) = load_and_run(&yaml, opts()).await;
  let summary = result.expect("halt is a success");
  assert!(summary.successful);
  assert!(summary.halted);
  assert_eq!(summary.steps.len(), 1, "s2 must not run after halt");
  assert!(
    events
      .iter()
      .any(|e| matches!(e, PipelineEvent::PipelineHalted { after_step, .. } if after_step == "s1"))
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn halt_if_evaluation_error_fails_the_step() {
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.log-and-output\n      haltIf: \"this is not @ valid\"\n",
    url = fixture_url("test_plugin.wasm")
  );
  let (result, _events) = load_and_run(&yaml, opts()).await;
  let Err(err) = result else {
    panic!("a broken haltIf must fail the step");
  };
  assert_eq!(err.exit_code(), 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn all_steps_filtered_out_yields_seed_warning_and_success() {
  // stages_filter selects a stage that doesn't exist → zero executable steps.
  let mut o = opts();
  o.stages_filter = vec!["nonexistent".to_string()];
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.log-and-output\n",
    url = fixture_url("test_plugin.wasm")
  );
  let (result, _events) = load_and_run(&yaml, o).await;
  let summary = result.expect("run ok");
  assert!(summary.successful);
  assert!(summary.steps.is_empty());
  assert_eq!(
    summary.warnings,
    vec!["No middlewares registered in the pipeline.".to_string()]
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn step_timeout_is_a_fatal_abort_even_with_continue_on_error() {
  let mut o = opts();
  o.step_timeout = Some(Duration::from_millis(150));
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: slow\n      run: tp.sleep\n      continueOnError: \"true\"\n      config:\n        ms: \"600000\"\n    - name: after\n      run: tp.log-and-output\n",
    url = fixture_url("test_plugin.wasm")
  );
  let (result, _events) = load_and_run(&yaml, o).await;
  let Err(err) = result else {
    panic!("timeout must abort");
  };
  assert_eq!(err.exit_code(), 4);
  match err {
    PipelineError::StepTimedOut(msg) => assert!(msg.contains("timed out"), "got {msg}"),
    other => panic!("expected StepTimedOut, got {other:?}"),
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_before_a_step_stops_with_the_boundary_message() {
  let eng = Engine::new(EngineSettings::default()).unwrap();
  let (tx, _rx) = event_channel();
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.log-and-output\n",
    url = fixture_url("test_plugin.wasm")
  );
  let pipeline = Pipeline::load(&eng, &manifest(&yaml), opts(), &tx, &CancellationToken::new())
    .await
    .expect("load ok");
  let cancel = CancellationToken::new();
  cancel.cancel(); // already cancelled before the first boundary check
  let Err(err) = within_limit(pipeline.run(tx, cancel)).await else {
    panic!("must stop");
  };
  match err {
    PipelineError::Execution(msg) => assert_eq!(msg, "Pipeline execution was cancelled."),
    other => panic!("expected Execution, got {other:?}"),
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_during_execute_stops_with_the_user_message() {
  let eng = Engine::new(EngineSettings::default()).unwrap();
  let (tx, mut rx) = event_channel();
  let yaml = format!(
    "name: d\nplugins:\n  - name: tp\n    url: {url}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: slow\n      run: tp.sleep\n      config:\n        ms: \"600000\"\n",
    url = fixture_url("test_plugin.wasm")
  );
  let pipeline = Pipeline::load(&eng, &manifest(&yaml), opts(), &tx, &CancellationToken::new())
    .await
    .expect("load ok");
  let cancel = CancellationToken::new();
  let canceller = cancel.clone();
  tokio::spawn(async move {
    while let Some(event) = rx.recv().await {
      if matches!(event, PipelineEvent::StepStarted { .. }) {
        break;
      }
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    canceller.cancel();
  });
  let Err(err) = within_limit(pipeline.run(tx, cancel)).await else {
    panic!("must be cancelled");
  };
  match err {
    PipelineError::Execution(msg) => {
      assert_eq!(msg, "Pipeline execution was cancelled by the user.");
    }
    other => panic!("expected Execution, got {other:?}"),
  }
}

const LOGGED: usize = 5000;

fn log_lines_yaml() -> String {
  format!(
    "plugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.log-lines\n      continueOnError: \"true\"\n      config:\n        logLines: '{LOGGED}'\n    - name: s2\n      run: tp.log-lines\n",
    fixture_url("test_plugin_logs.wasm")
  )
}

/// Starts the logging pipeline and lets the caller decide when to read events.
async fn start_logging(
  o: PipelineOptions,
  cancel: CancellationToken,
) -> (JoinHandle<Result<PipelineSummary, PipelineError>>, EventReceiver) {
  let eng = Engine::new(EngineSettings::default()).unwrap();
  let (tx, rx) = event_channel();
  let pipeline = Pipeline::load(&eng, &manifest(&log_lines_yaml()), o, &tx, &CancellationToken::new())
    .await
    .expect("load ok");
  (tokio::spawn(pipeline.run(tx, cancel)), rx)
}

fn start_logging_load(cancel: CancellationToken) -> (JoinHandle<Result<Pipeline, PipelineError>>, EventReceiver) {
  let yaml = format!(
    "plugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\n    config:\n      logLines: '{LOGGED}'\nstages:\n  build:\n    - name: s1\n      run: tp.log-lines\n",
    fixture_url("test_plugin_logs.wasm")
  );
  let eng = Engine::new(EngineSettings::default()).unwrap();
  let (tx, rx) = event_channel();
  let load = tokio::spawn(async move { Pipeline::load(&eng, &manifest(&yaml), opts(), &tx, &cancel).await });
  (load, rx)
}

async fn failure_of<T>(run: JoinHandle<Result<T, PipelineError>>) -> PipelineError {
  let result = within_limit(run).await.expect("no panic");
  let Err(err) = result else {
    panic!("must stop");
  };
  err
}

fn logged(events: &[PipelineEvent]) -> usize {
  events
    .iter()
    .filter(|event| matches!(event, PipelineEvent::StepLog { message, .. } if message.starts_with("line ")))
    .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_paused_by_an_unread_backlog_still_times_out() {
  let mut o = opts();
  o.step_timeout = Some(Duration::from_secs(1));
  let (run, mut rx) = start_logging(o, CancellationToken::new()).await;
  let err = failure_of(run).await;
  let events = drain(&mut rx);
  assert_eq!(err.to_string(), "pipeline execution failed: Step 's1' timed out after 1s");
  let kept = logged(&events);
  assert!(kept > 0 && kept < LOGGED, "the backlog paused the plugin: {kept}");
  assert!(matches!(events.last(), Some(PipelineEvent::PipelineFinished { .. })));
}

async fn wait_for_the_first_line(rx: &mut EventReceiver) {
  loop {
    let event = rx.recv().await.expect("the queue closed before the first log line");
    if matches!(event, PipelineEvent::StepLog { message, .. } if message == "line 0") {
      break;
    }
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_step_paused_by_an_unread_backlog_is_still_canceled() {
  let cancel = CancellationToken::new();
  let (run, mut rx) = start_logging(opts(), cancel.clone()).await;
  within_limit(wait_for_the_first_line(&mut rx)).await;
  tokio::time::sleep(Duration::from_secs(1)).await;
  assert!(!run.is_finished());
  cancel.cancel();
  let err = failure_of(run).await;
  let events = drain(&mut rx);
  assert_eq!(
    err.to_string(),
    "pipeline execution failed: Pipeline execution was cancelled by the user."
  );
  let kept = logged(&events);
  assert!(kept > 0 && kept < LOGGED, "the backlog paused the plugin: {kept}");
}

/// Waiting for the first line during load includes compiling the plugin.
const LOAD_FIRST_LINE_LIMIT: Duration = Duration::from_secs(120);

#[tokio::test(flavor = "multi_thread")]
async fn a_load_paused_by_an_unread_backlog_is_canceled() {
  let cancel = CancellationToken::new();
  let (load, mut rx) = start_logging_load(cancel.clone());
  within(LOAD_FIRST_LINE_LIMIT, wait_for_the_first_line(&mut rx)).await;
  tokio::time::sleep(Duration::from_secs(1)).await;
  assert!(!load.is_finished());
  cancel.cancel();
  let err = failure_of(load).await;
  assert_eq!(
    err.to_string(),
    "pipeline execution failed: Pipeline execution was cancelled by the user."
  );
  assert_eq!(err.exit_code(), 4);
  let events = drain(&mut rx);
  let kept = logged(&events);
  assert!(kept > 0 && kept < LOGGED, "the backlog paused the plugin: {kept}");
  assert!(!events.iter().any(|e| matches!(e, PipelineEvent::PipelineFinished { .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_load_whose_token_is_already_canceled_starts_no_plugin() {
  let cancel = CancellationToken::new();
  cancel.cancel();
  let (load, mut rx) = start_logging_load(cancel);
  let err = failure_of(load).await;
  assert_eq!(
    err.to_string(),
    "pipeline execution failed: Pipeline execution was cancelled by the user."
  );
  assert_eq!(err.exit_code(), 4);
  assert!(drain(&mut rx).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_whose_receiver_is_gone_finishes() {
  let eng = Engine::new(EngineSettings::default()).unwrap();
  let (tx, rx) = event_channel();
  drop(rx);
  let pipeline = Pipeline::load(&eng, &manifest(&log_lines_yaml()), opts(), &tx, &CancellationToken::new())
    .await
    .expect("load ok");
  let summary = within_limit(pipeline.run(tx, CancellationToken::new()))
    .await
    .expect("run ok");
  assert!(summary.successful);
}

/// A loaded pipeline whose reader already has more to read than the backlog holds.
async fn pipeline_with_a_full_backlog(o: PipelineOptions) -> (Pipeline, EventSender, EventReceiver) {
  let eng = Engine::new(EngineSettings::default()).unwrap();
  let (tx, rx) = event_channel();
  let pipeline = Pipeline::load(&eng, &manifest(&log_lines_yaml()), o, &tx, &CancellationToken::new())
    .await
    .expect("load ok");
  tx.log("filler", LogLevel::Info, &"x".repeat(1024 * 1024));
  (pipeline, tx, rx)
}

#[tokio::test]
async fn a_step_waits_for_the_reader_before_it_starts_and_can_be_canceled() {
  let (pipeline, tx, mut rx) = pipeline_with_a_full_backlog(opts()).await;
  let cancel = CancellationToken::new();
  let (result, ()) = tokio::join!(biased; within_limit(pipeline.run(tx, cancel.clone())), async { cancel.cancel() });
  let Err(err) = result else {
    panic!("must stop");
  };
  assert_eq!(
    err.to_string(),
    "pipeline execution failed: Pipeline execution was cancelled by the user."
  );
  assert_eq!(logged(&drain(&mut rx)), 0, "the plugin never ran");
}

#[tokio::test]
async fn a_step_that_waits_for_the_reader_times_out() {
  let mut o = opts();
  o.step_timeout = Some(Duration::from_millis(200));
  let (pipeline, tx, mut rx) = pipeline_with_a_full_backlog(o).await;
  let Err(err) = within_limit(pipeline.run(tx, CancellationToken::new())).await else {
    panic!("must stop");
  };
  assert_eq!(err.to_string(), "pipeline execution failed: Step 's1' timed out after 200ms");
  assert_eq!(logged(&drain(&mut rx)), 0, "the plugin never ran");
}

#[tokio::test]
async fn a_step_that_computes_forever_times_out() {
  let yaml = format!(
    "plugins:\n  - name: tp\n    url: {}\n    permissions:\n      network: [api.example.com]\nstages:\n  build:\n    - name: s1\n      run: tp.spin\n",
    fixture_url("test_plugin_spin.wasm")
  );
  let options = PipelineOptions {
    step_timeout: Some(Duration::from_millis(300)),
    ..opts()
  };
  let (result, _events) = load_and_run(&yaml, options).await;
  let error = result.expect_err("the step never returns");
  assert!(error.to_string().contains("Step 's1' timed out after 300ms"), "{error}");
}

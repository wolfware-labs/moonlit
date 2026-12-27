mod error_line;

use crate::cli::{OutputMode, RunArgs};
use crate::manifest::resolve_manifest_path;
use crate::render::Header;
use crate::render::output::{Output, Report};
use crate::{compat, render, signal};
use moonlit_engine::engine::Engine;
use moonlit_engine::engine::config::EngineSettings;
use moonlit_engine::pipeline::manifest::PipelineManifest;
use moonlit_engine::pipeline::{EventSender, Pipeline, PipelineError, PipelineOptions, event_channel};
use tokio_util::sync::CancellationToken;

#[must_use]
pub async fn run(output: Option<OutputMode>, verbose: bool, args: RunArgs) -> i32 {
  let json = render::resolve_mode(output) == OutputMode::Json;

  let manifest_path = match resolve_manifest_path(args.file_path.as_deref()) {
    Ok(p) => p,
    Err(e) => {
      let code = e.exit_code();
      report(e, code, json);
      return code;
    }
  };

  let manifest = match PipelineManifest::from_file(&manifest_path) {
    Ok(m) => m,
    Err(e) => {
      let code = e.exit_code();
      report(e, code, json);
      return code;
    }
  };

  let header = build_header(&manifest, &args.stages);

  let opts = PipelineOptions {
    stages_filter: args.stages.clone(),
    cli_args: args.args.clone(),
    step_timeout: args.step_timeout,
    offline: args.offline,
  };

  let engine = match Engine::new(EngineSettings::default()) {
    Ok(e) => e,
    Err(e) => {
      let code = e.exit_code();
      report(e, code, json);
      return code;
    }
  };

  let cancel = CancellationToken::new();
  let notice = signal::spawn_watcher(cancel.clone());
  let (events, unread) = event_channel();
  let output = Output::start(render::for_mode(output, verbose), header, unread);

  let outcome = execute(&engine, &manifest, opts, events.clone(), cancel.clone(), args.dry_run).await;
  // The one place that ends the queue. A plugin that still computes holds a sender and would keep it open.
  events.finish();
  let code = exit_code(&outcome);
  let timed_out = matches!(outcome, Err(PipelineError::StepTimedOut(_)));
  let report = match outcome {
    Ok(()) => None,
    Err(e) => Some(failure_report(e, code, json, args.offline).await),
  };
  let stopped = async {
    if !timed_out {
      cancel.cancelled().await;
    }
  };
  if output.finish(report, stopped).await && cancel.is_cancelled() {
    notice.printed().await;
  }
  code
}

#[expect(
  clippy::result_large_err,
  reason = "PipelineError holds the unboxed ConfigDiagnostic the engine returns (decided in the engine)"
)]
async fn execute(
  engine: &Engine,
  manifest: &PipelineManifest,
  opts: PipelineOptions,
  events: EventSender,
  cancel: CancellationToken,
  load_only: bool,
) -> Result<(), PipelineError> {
  let pipeline = Pipeline::load(engine, manifest, opts, &events, &cancel).await?;
  if load_only {
    return Ok(());
  }
  pipeline.run(events, cancel).await.map(drop)
}

async fn failure_report(error: PipelineError, code: i32, json: bool, offline: bool) -> Report {
  if json {
    let plugins = incompatible_json(&error);
    return Box::new(move || report_with(error, code, json, plugins));
  }
  if let PipelineError::IncompatiblePlugins(list) = &error {
    let suggestions = compat::render(&compat::suggestions(list, offline).await);
    return Box::new(move || {
      report(error, code, json);
      eprint!("{suggestions}");
    });
  }
  Box::new(move || report(error.for_terminal(), code, json))
}

#[must_use]
fn exit_code(outcome: &Result<(), PipelineError>) -> i32 {
  match outcome {
    Ok(()) => 0,
    Err(e) => e.exit_code(),
  }
}

#[must_use]
fn build_header(manifest: &PipelineManifest, stages_filter: &[String]) -> Header {
  let peeked = manifest.peek_stages();
  let stages = if stages_filter.is_empty() {
    peeked
  } else {
    stages_filter.to_vec()
  };
  Header::new(
    manifest.working_dir.clone(),
    manifest.file_name.clone(),
    &stages,
    manifest.peek_name(),
  )
}

#[must_use]
fn incompatible_json(err: &PipelineError) -> Option<serde_json::Value> {
  let PipelineError::IncompatiblePlugins(list) = err else {
    return None;
  };
  let plugins: Vec<serde_json::Value> = list
    .iter()
    .map(|p| {
      serde_json::json!({
        "name": p.name,
        "url": p.url,
        "built_for": p.plugin_world,
        "supports": p.engine_world,
      })
    })
    .collect();
  Some(serde_json::Value::Array(plugins))
}

fn report<E>(err: E, code: i32, json: bool)
where
  E: miette::Diagnostic + Send + Sync + 'static,
{
  report_with(err, code, json, None);
}

fn report_with<E>(err: E, code: i32, json: bool, plugins: Option<serde_json::Value>)
where
  E: miette::Diagnostic + Send + Sync + 'static,
{
  if json {
    let _ = error_line::write_json_error(std::io::stdout().lock(), &err, code, plugins);
  } else {
    eprintln!("{:?}", miette::Report::new(err));
  }
}

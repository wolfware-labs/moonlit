use crate::cli::{OutputMode, RunArgs};
use crate::manifest::resolve_manifest_path;
use crate::render::{Header, Renderer};
use crate::{compat, render, signal};
use moonlit_engine::engine::Engine;
use moonlit_engine::engine::config::EngineSettings;
use moonlit_engine::pipeline::manifest::PipelineManifest;
use moonlit_engine::pipeline::{Pipeline, PipelineError, PipelineOptions, PipelineSummary};
use tokio::sync::mpsc;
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
  let renderer = render::for_mode(output, verbose);

  let outcome = execute(&engine, &manifest, opts, header, renderer, cancel.clone(), args.dry_run).await;
  let code = exit_code(&outcome);
  if let Err(e) = outcome {
    if json {
      let plugins = incompatible_json(&e);
      report_with(e, code, json, plugins);
    } else if let PipelineError::IncompatiblePlugins(list) = &e {
      let entries = compat::suggestions(list, args.offline).await;
      report(e, code, json);
      eprint!("{}", compat::render(&entries));
    } else {
      report(e.for_terminal(), code, json);
    }
  }
  if cancel.is_cancelled() {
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
  header: Header,
  renderer: Box<dyn Renderer>,
  cancel: CancellationToken,
  load_only: bool,
) -> Result<Option<PipelineSummary>, PipelineError> {
  let (tx, mut rx) = mpsc::channel(256);

  let consumer = tokio::spawn(async move {
    let mut renderer = renderer;
    renderer.header(&header);
    while let Some(event) = rx.recv().await {
      renderer.handle(&event);
    }
    renderer.finish();
  });

  let load = Pipeline::load(engine, manifest, opts, &tx).await;
  let pipeline = match load {
    Ok(p) => p,
    Err(e) => {
      drop(tx); // close the channel so the consumer drains and exits
      let _ = consumer.await;
      return Err(e);
    }
  };

  if load_only {
    drop(pipeline);
    drop(tx);
    let _ = consumer.await;
    return Ok(None);
  }

  let result = pipeline.run(tx, cancel).await; // moves tx; closes channel on return
  let _ = consumer.await;
  result.map(Some)
}

#[must_use]
fn exit_code(outcome: &Result<Option<PipelineSummary>, PipelineError>) -> i32 {
  match outcome {
    Ok(_) => 0,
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
    let mut obj = serde_json::json!({ "type": "error", "message": err.to_string(), "exit_code": code });
    if let Some(plugins) = plugins {
      obj["plugins"] = plugins;
    }
    println!("{obj}");
  } else {
    eprintln!("{:?}", miette::Report::new(err));
  }
}

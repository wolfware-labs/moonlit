use std::sync::Arc;

use moonlit_engine::pipeline::config::{FilesystemAccess, Permissions};
use moonlit_engine::plugin::host::{NullSink, ReleaseContext};
use moonlit_engine::plugin::{Plugin, PluginInstance, PluginInstanceConfig};

const FIXTURE: &[u8] = include_bytes!("fixtures/pdk_sample.wasm");

fn cfg() -> PluginInstanceConfig {
  PluginInstanceConfig {
    working_directory: std::env::temp_dir(),
    permissions: Permissions::full_trust(),
    config_view: serde_json::json!({ "plugin": { "name": "pdk-sample" } }),
    env_snapshot: vec![],
  }
}

fn ctx(step: &str) -> ReleaseContext {
  ReleaseContext {
    working_directory: "/work".to_string(),
    step_name: step.to_string(),
  }
}

async fn instance() -> PluginInstance {
  let eng = moonlit_engine::engine::Engine::try_default().unwrap();
  Plugin::instantiate(&eng, FIXTURE, cfg(), Arc::new(NullSink))
    .await
    .expect("pdk-sample instantiates")
}

#[tokio::test]
async fn describe_reports_sdk_metadata_and_init_succeeds() {
  let mut p = instance().await;
  let meta = p.describe().await.expect("describe Ok");
  assert_eq!(meta.name, "pdk-sample");
  assert_eq!(meta.version, "0.1.0");
  assert_eq!(p.init(&serde_json::json!({})).await, Ok(()));
}

#[tokio::test]
async fn lists_sdk_middlewares() {
  let mut p = instance().await;
  let mws = p.list_middlewares().await.unwrap();
  let names: Vec<_> = mws.iter().map(|m| m.name.as_str()).collect();
  assert!(names.contains(&"echo"));
  assert!(names.contains(&"fail"));
  let echo = mws.iter().find(|m| m.name == "echo").unwrap();
  assert_eq!(echo.description, "echoes config and reads plugin:name");
}

#[tokio::test]
async fn execute_echo_coerces_config_and_reads_get_config() {
  let mut p = instance().await;
  // `times` sent as a string, as the engine always does — the SDK coerces it.
  let result = p
    .execute("echo", ctx("compile"), &serde_json::json!({ "times": "3", "label": "hi" }))
    .await
    .expect("execute Ok");
  assert!(result.successful);
  assert_eq!(result.warnings, vec!["sample warning".to_string()]);
  let map: std::collections::HashMap<_, _> = result.output.into_iter().collect();
  assert_eq!(map["times"], serde_json::json!(3));
  assert_eq!(map["label"], serde_json::json!("hi"));
  assert_eq!(map["step"], serde_json::json!("compile"));
  assert_eq!(map["plugin_name"], serde_json::json!("pdk-sample"));
}

#[tokio::test]
async fn execute_fail_reports_error() {
  let mut p = instance().await;
  let result = p
    .execute("fail", ctx("s"), &serde_json::json!({}))
    .await
    .expect("execute call Ok (result carries the failure)");
  assert!(!result.successful);
  assert_eq!(result.error_message.as_deref(), Some("intentional failure"));
}

#[tokio::test]
async fn execute_fail_reports_a_label_that_is_not_an_object() {
  let mut p = instance().await;
  for (label, expected) in [("[]", "config error: expected object, got []"), ("{}", "intentional failure")] {
    let result = p
      .execute("fail", ctx("s"), &serde_json::json!({ "label": label }))
      .await
      .expect("execute call Ok (result carries the failure)");
    assert!(!result.successful);
    assert_eq!(result.error_message.as_deref(), Some(expected));
    assert!(result.output.is_empty());
  }
}

#[tokio::test]
async fn file_path_reads_only_the_preopen() {
  let root = tempfile::tempdir().unwrap();
  std::fs::write(root.path().join("inside.txt"), "inside").unwrap();
  std::fs::create_dir(root.path().join("decoy")).unwrap();
  std::fs::write(root.path().join("decoy/inside.txt"), "wrong").unwrap();

  let eng = moonlit_engine::engine::Engine::try_default().unwrap();
  let instantiate = |permissions| {
    let config = PluginInstanceConfig {
      working_directory: root.path().to_path_buf(),
      permissions,
      config_view: serde_json::json!({}),
      env_snapshot: vec![],
    };
    Plugin::instantiate(&eng, FIXTURE, config, Arc::new(NullSink))
  };
  let mut reader = instantiate(Permissions {
    filesystem: FilesystemAccess::ReadOnly,
    ..Permissions::deny()
  })
  .await
  .unwrap();
  let context = ReleaseContext {
    working_directory: "decoy".into(),
    step_name: "read".into(),
  };
  let input = serde_json::json!({ "path": "inside.txt" });
  let read = reader.execute("read-file", context.clone(), &input).await.unwrap();
  assert!(read.successful, "{read:?}");
  let output: std::collections::HashMap<_, _> = read.output.into_iter().collect();
  assert_eq!(output["path"], "inside.txt", "{output:?}");
  assert_eq!(output["text"], "inside");
  assert_eq!(output["working_dir"], "decoy");

  let spelled = serde_json::json!({ "path": ".//inside.txt" });
  let read = reader.execute("read-file", context.clone(), &spelled).await.unwrap();
  assert!(read.successful, "{read:?}");
  let output: std::collections::HashMap<_, _> = read.output.into_iter().collect();
  assert_eq!(output["path"], ".//inside.txt", "{output:?}");
  assert_eq!(output["text"], "inside");

  let invalid = serde_json::json!({ "path": "../inside.txt" });
  let refused = reader.execute("read-file", context.clone(), &invalid).await.unwrap();
  assert!(!refused.successful);
  assert_eq!(
    refused.error_message.as_deref(),
    Some("file path must not contain a parent segment")
  );
  assert!(refused.output.is_empty());

  let mut ungranted = instantiate(Permissions::deny()).await.unwrap();
  let denied = ungranted.execute("read-file", context, &input).await.unwrap();
  assert!(!denied.successful);
  assert!(denied.output.is_empty());
  let error = denied.error_message.unwrap();
  assert!(error.starts_with("cannot read inside.txt: "), "{error}");
}

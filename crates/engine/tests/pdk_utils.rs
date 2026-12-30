use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use moonlit_engine::pipeline::config::{FilesystemAccess, Permissions};
use moonlit_engine::plugin::host::{NullSink, ReleaseContext};
use moonlit_engine::plugin::middleware::MiddlewareResult;
use moonlit_engine::plugin::{Plugin, PluginInstance, PluginInstanceConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wiremock::matchers::{body_bytes, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const FIXTURE: &[u8] = include_bytes!("fixtures/pdk_sample.wasm");
const HANG_GUARD: Duration = Duration::from_secs(30);

fn perms(network: Vec<&str>, exec: Vec<&str>) -> Permissions {
  Permissions {
    network: network.into_iter().map(String::from).collect(),
    exec: exec.into_iter().map(String::from).collect(),
    env: vec!["*".to_string()],
    filesystem: FilesystemAccess::ReadWrite,
  }
}

fn cfg(permissions: Permissions, env_snapshot: Vec<(String, String)>) -> PluginInstanceConfig {
  PluginInstanceConfig {
    working_directory: std::env::temp_dir(),
    permissions,
    config_view: serde_json::json!({}),
    env_snapshot,
  }
}

fn ctx(step: &str) -> ReleaseContext {
  ReleaseContext {
    working_directory: "/work".to_string(),
    step_name: step.to_string(),
  }
}

async fn instance(config: PluginInstanceConfig) -> PluginInstance {
  let eng = moonlit_engine::engine::Engine::try_default().unwrap();
  Plugin::instantiate(&eng, FIXTURE, config, Arc::new(NullSink))
    .await
    .expect("pdk-sample instantiates")
}

fn pattern(size: usize) -> Vec<u8> {
  (0..size).map(|i| u8::try_from(i % 251).unwrap()).collect()
}

async fn post(plugin: &mut PluginInstance, config: &serde_json::Value) -> MiddlewareResult {
  tokio::time::timeout(HANG_GUARD, plugin.execute("http-post", ctx("post"), config))
    .await
    .unwrap_or_else(|_| panic!("http-post timed out with {config}"))
    .expect("execute Ok")
}

#[track_caller]
fn upload_output(result: MiddlewareResult, context: impl std::fmt::Display) -> HashMap<String, serde_json::Value> {
  assert!(result.successful, "{context}: {result:?}");
  result.output.into_iter().collect()
}

#[derive(Clone, Copy)]
enum Upload {
  Close,
  Unread,
  ReadLater,
  CutAnswer,
  StallAnswer,
}

fn answers_early(upload: Upload) -> String {
  const HEAD: &[u8] = b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 9\r\n\r\n";

  let socket = tokio::net::TcpSocket::new_v4().unwrap();
  // Fixed, so an answer does not make room for more of the upload.
  socket.set_recv_buffer_size(64 * 1024).unwrap();
  socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
  let listener = socket.listen(16).unwrap();
  let addr = listener.local_addr().unwrap();
  tokio::spawn(async move {
    while let Ok((mut stream, _)) = listener.accept().await {
      tokio::spawn(async move {
        let mut request = vec![0; 64 * 1024];
        if !matches!(stream.read(&mut request).await, Ok(1..)) {
          return;
        }
        match upload {
          Upload::Close | Upload::Unread => {
            if matches!(upload, Upload::Unread) {
              // By now the kit waits for room.
              tokio::time::sleep(Duration::from_millis(300)).await;
            }
            let _ = stream.write_all(&[HEAD, b"too large"].concat()).await;
            if matches!(upload, Upload::Unread) {
              std::future::pending::<()>().await;
            }
          }
          Upload::CutAnswer => {
            let _ = stream.write_all(&[HEAD, b"too"].concat()).await;
          }
          Upload::ReadLater | Upload::StallAnswer => {
            let _ = stream.write_all(HEAD).await;
            if matches!(upload, Upload::StallAnswer) {
              std::future::pending::<()>().await;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            while let Ok(Ok(1..)) = tokio::time::timeout(Duration::from_millis(500), stream.read(&mut request)).await {}
            let _ = stream.write_all(b"too large").await;
          }
        }
      });
    }
  });
  format!("http://{addr}/upload")
}

#[tokio::test(flavor = "multi_thread")]
async fn run_echo_executes_a_real_subprocess() {
  let mut p = instance(cfg(perms(vec![], vec!["echo"]), vec![])).await;
  let r = p
    .execute("run-echo", ctx("run"), &serde_json::json!({}))
    .await
    .expect("execute Ok");
  assert!(r.successful, "{r:?}");
  let map: std::collections::HashMap<_, _> = r.output.into_iter().collect();
  assert_eq!(map["exit_code"], serde_json::json!(0));
  assert_eq!(map["stdout"], serde_json::json!("hello"));
}

#[tokio::test(flavor = "multi_thread")]
async fn spawn_echo_streams_lines() {
  let mut p = instance(cfg(perms(vec![], vec!["echo"]), vec![])).await;
  let r = p
    .execute("spawn-echo", ctx("spawn"), &serde_json::json!({}))
    .await
    .expect("execute Ok");
  assert!(r.successful, "{r:?}");
  let map: std::collections::HashMap<_, _> = r.output.into_iter().collect();
  assert_eq!(map["exit_code"], serde_json::json!(0));
  assert_eq!(map["lines"], serde_json::json!("hello"));
}

#[tokio::test(flavor = "multi_thread")]
async fn http_get_round_trips_against_mock_server() {
  let server = MockServer::start().await;
  Mock::given(method("GET"))
    .and(path("/data"))
    .respond_with(ResponseTemplate::new(200).set_body_string("pong"))
    .mount(&server)
    .await;
  let authority = server.uri().strip_prefix("http://").unwrap().to_string();
  let step_cfg = serde_json::json!({ "scheme": "http", "authority": authority, "path": "/data" });

  let mut p = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let r = p.execute("http-get", ctx("http"), &step_cfg).await.expect("execute Ok");
  assert!(r.successful, "{r:?}");
  let map: std::collections::HashMap<_, _> = r.output.into_iter().collect();
  assert_eq!(map["status"], serde_json::json!(200));
  assert_eq!(map["body"], serde_json::json!("pong"));
}

#[tokio::test(flavor = "multi_thread")]
async fn http_get_inflates_gzip_response() {
  let server = MockServer::start().await;
  let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
  enc.write_all(b"zipped").unwrap();
  let gz = enc.finish().unwrap();
  Mock::given(method("GET"))
    .and(path("/gz"))
    .respond_with(
      ResponseTemplate::new(200)
        .insert_header("content-encoding", "gzip")
        .set_body_bytes(gz),
    )
    .mount(&server)
    .await;
  let authority = server.uri().strip_prefix("http://").unwrap().to_string();
  let step_cfg = serde_json::json!({ "scheme": "http", "authority": authority, "path": "/gz" });

  let mut p = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let r = p.execute("http-get", ctx("gz"), &step_cfg).await.expect("execute Ok");
  assert!(r.successful, "{r:?}");
  let map: std::collections::HashMap<_, _> = r.output.into_iter().collect();
  assert_eq!(map["body"], serde_json::json!("zipped"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_body_of_one_chunk_is_delivered() {
  let size = 4096;
  let server = MockServer::start().await;
  Mock::given(method("POST"))
    .and(path("/upload"))
    .and(body_bytes(pattern(size)))
    .respond_with(ResponseTemplate::new(201))
    .expect(1)
    .mount(&server)
    .await;
  let config = serde_json::json!({ "url": format!("{}/upload", server.uri()), "size": size });
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let result = post(&mut plugin, &config).await;
  let map = upload_output(result, &config);
  assert_eq!(map["status"], serde_json::json!(201));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_small_request_keeps_an_early_answer() {
  let url = answers_early(Upload::Close);
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  for size in [0, 4096] {
    let config = serde_json::json!({ "url": url, "size": size });
    for attempt in 1..=50 {
      let result = post(&mut plugin, &config).await;
      let map = upload_output(result, format_args!("{size} bytes, attempt {attempt}"));
      assert_eq!(map["status"], serde_json::json!(413), "{size} bytes, attempt {attempt}");
      assert_eq!(map["body"], serde_json::json!("too large"), "{size} bytes, attempt {attempt}");
    }
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_body_of_any_size_is_delivered() {
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  for size in [0, 4097, 2 * 1024 * 1024, 3 * 1024 * 1024] {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/upload"))
      .and(body_bytes(pattern(size)))
      .respond_with(ResponseTemplate::new(201))
      .expect(1)
      .mount(&server)
      .await;
    let config = serde_json::json!({ "url": format!("{}/upload", server.uri()), "size": size });
    let result = post(&mut plugin, &config).await;
    let map = upload_output(result, &config);
    assert_eq!(map["status"], serde_json::json!(201), "{size} bytes");
  }
}

/// Without a declared length, the host reads the body to its end and reports one that was not finished.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_without_a_body_is_finished() {
  let server = MockServer::start().await;
  Mock::given(method("POST"))
    .and(path("/upload"))
    .and(|request: &wiremock::Request| !request.headers.contains_key("content-length"))
    .respond_with(ResponseTemplate::new(201))
    .expect(1)
    .mount(&server)
    .await;
  let config = serde_json::json!({ "url": format!("{}/upload", server.uri()) });
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let result = post(&mut plugin, &config).await;
  let map = upload_output(result, &config);
  assert_eq!(map["status"], serde_json::json!(201));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_body_to_a_denied_host_reports_the_denial() {
  let server = MockServer::start().await;
  Mock::given(path("/upload"))
    .respond_with(ResponseTemplate::new(201))
    .expect(0)
    .mount(&server)
    .await;
  let mut plugin = instance(cfg(perms(vec!["example.com"], vec![]), vec![])).await;
  let config = serde_json::json!({ "url": format!("{}/upload", server.uri()), "size": 3 * 1024 * 1024 });
  let result = post(&mut plugin, &config).await;
  server.verify().await;
  assert!(!result.successful, "{result:?}");
  let message = result.error_message.unwrap();
  assert!(message.contains("HttpRequestDenied"), "{message}");
  assert!(message.contains("permissions.network"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_body_reports_a_refused_connection() {
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  // Nothing listens on port 1.
  for size in [2 * 1024 * 1024, 3 * 1024 * 1024] {
    let config = serde_json::json!({ "url": "http://127.0.0.1:1/upload", "size": size });
    let result = post(&mut plugin, &config).await;
    assert!(!result.successful, "{size} bytes: {result:?}");
    let message = result.error_message.unwrap();
    assert!(message.contains("ConnectionRefused"), "{size} bytes: {message}");
  }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_timeout_covers_the_upload() {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let addr = listener.local_addr().unwrap();
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let config = serde_json::json!({ "url": format!("http://{addr}/upload"), "size": 32 * 1024 * 1024, "timeoutMs": 1000 });
  let result = post(&mut plugin, &config).await;
  assert!(!result.successful, "{result:?}");
  let message = result.error_message.unwrap();
  assert!(message.contains("ConnectionReadTimeout"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_timeout_covers_a_stalled_response_body() {
  let url = answers_early(Upload::StallAnswer);
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let config = serde_json::json!({ "url": url, "size": 0, "timeoutMs": 5000 });
  let result = post(&mut plugin, &config).await;
  assert!(!result.successful, "{result:?}");
  let message = result.error_message.unwrap();
  assert!(message.starts_with("body read:"), "{message}");
  assert!(message.contains("connection read timeout"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_ends_an_upload_the_server_does_not_read() {
  let url = answers_early(Upload::Unread);
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let config = serde_json::json!({ "url": url, "size": 32 * 1024 * 1024 });
  let result = post(&mut plugin, &config).await;
  let map = upload_output(result, &config);
  assert_eq!(map["status"], serde_json::json!(413));
  assert_eq!(map["body"], serde_json::json!("too large"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_survives_an_unfinished_upload() {
  let url = answers_early(Upload::ReadLater);
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let config = serde_json::json!({ "url": url, "size": 32 * 1024 * 1024 });
  let result = post(&mut plugin, &config).await;
  let map = upload_output(result, &config);
  assert_eq!(map["status"], serde_json::json!(413));
  assert_eq!(map["body"], serde_json::json!("too large"));
}

async fn upload_server(verb: &str, size: usize) -> MockServer {
  let server = MockServer::start().await;
  Mock::given(method(verb))
    .and(path("/upload"))
    .and(header("content-length", size.to_string()))
    .and(body_bytes(pattern(size)))
    .respond_with(ResponseTemplate::new(201))
    .expect(1)
    .mount(&server)
    .await;
  server
}

async fn assert_body_and_length(verb: &str) {
  let size = 4097;
  let server = upload_server(verb, size).await;
  let config = serde_json::json!({ "url": format!("{}/upload", server.uri()), "size": size, "method": verb });
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let map = upload_output(post(&mut plugin, &config).await, &config);
  assert_eq!(map["status"], serde_json::json!(201), "{verb}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_get_method_delivers_the_body_and_its_length() {
  assert_body_and_length("GET").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_patch_method_delivers_the_body_and_its_length() {
  assert_body_and_length("PATCH").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsupported_method_is_refused_before_sending() {
  let server = MockServer::start().await;
  Mock::given(path("/upload"))
    .respond_with(ResponseTemplate::new(201))
    .expect(0)
    .mount(&server)
    .await;
  let config = serde_json::json!({ "url": format!("{}/upload", server.uri()), "size": 4097, "method": "PUT" });
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let result = post(&mut plugin, &config).await;
  assert!(!result.successful, "{result:?}");
  assert_eq!(result.error_message.as_deref(), Some("unsupported method: PUT"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declared_content_length_is_delivered() {
  let size = 3 * 1024 * 1024;
  let server = upload_server("POST", size).await;
  let config = serde_json::json!({ "url": format!("{}/upload", server.uri()), "size": size, "declaredLength": size });
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let result = post(&mut plugin, &config).await;
  let map = upload_output(result, &config);
  assert_eq!(map["status"], serde_json::json!(201));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_cut_short_is_named() {
  let url = answers_early(Upload::CutAnswer);
  let mut plugin = instance(cfg(perms(vec!["127.0.0.1"], vec![]), vec![])).await;
  let config = serde_json::json!({ "url": url, "size": 0 });
  let result = post(&mut plugin, &config).await;
  assert!(!result.successful, "{result:?}");
  let message = result.error_message.unwrap();
  assert!(message.starts_with("body read:"), "{message}");
  assert!(message.contains("error reading a body from connection"), "{message}");
  assert!(!message.contains("handle:"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn read_env_sees_permission_filtered_env() {
  let env = vec![("SAMPLE_ENV".to_string(), "xyz".to_string())];
  let mut p = instance(cfg(perms(vec![], vec![]), env)).await;
  let r = p
    .execute("read-env", ctx("env"), &serde_json::json!({}))
    .await
    .expect("execute Ok");
  assert!(r.successful, "{r:?}");
  let map: std::collections::HashMap<_, _> = r.output.into_iter().collect();
  assert_eq!(map["SAMPLE_ENV"], serde_json::json!("xyz"));
}

//! Commands on a machine without certificate authorities, through the real binary.
#![cfg(target_os = "linux")]

#[path = "support/fixtures.rs"]
mod fixtures;
#[path = "support/isolated.rs"]
mod isolated;
#[path = "support/oci_mock.rs"]
mod oci_mock;

use std::path::Path;

use assert_cmd::assert::Assert;
use predicates::str::contains;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Nothing listens there, so a command that gets as far as connecting fails with another message.
const UNUSED: &str = "127.0.0.1:1";

/// `moonlit` with an empty list of certificate authorities, which only Linux reads from a file it is told.
fn moonlit() -> isolated::Moonlit {
  let mut moonlit = isolated::moonlit();
  moonlit.env("SSL_CERT_FILE", "/dev/null").env_remove("SSL_CERT_DIR");
  moonlit
}

fn assert_explained(assert: Assert, code: i32) {
  let checked = assert.code(code);
  assert_explanation(&isolated::unwrapped_stderr(checked.get_output()));
}

fn assert_explanation(text: &str) {
  assert!(text.contains("cannot verify HTTPS servers on this machine"), "{text}");
  assert!(text.contains("No CA certificates were loaded from the system"), "{text}");
  assert!(text.contains("SSL_CERT_FILE"), "{text}");
}

#[test]
fn a_plugin_download_says_why_it_fails() {
  let url = format!("https://{UNUSED}/plugin.wasm");
  assert_explained(moonlit().args(["plugin", "inspect", &url]).assert(), 3);
}

#[test]
fn a_plugin_pull_says_why_it_fails() {
  for host in [UNUSED, "registry.example.com"] {
    let url = format!("oci://{host}/acme/plugin:1.0.0");
    assert_explained(moonlit().args(["plugin", "inspect", &url]).assert(), 3);
  }
}

fn inspect(mut moonlit: isolated::Moonlit, url: &str, cache: &Path) {
  moonlit
    .env("MOONLIT_CACHE_DIR", cache)
    .args(["plugin", "inspect", url])
    .assert()
    .success();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cached_plugin_needs_no_authorities() {
  let wasm = fixtures::fixture_bytes("test_plugin.wasm");
  let server = MockServer::start().await;
  oci_mock::serve_plugin(&server, "acme/plugin", "1.0.0", &wasm, "moonlit:plugin@0.4.0").await;
  Mock::given(method("GET"))
    .and(path("/plugin.wasm"))
    .respond_with(ResponseTemplate::new(200).set_body_bytes(wasm))
    .mount(&server)
    .await;
  let cache = tempfile::tempdir().unwrap();
  for url in [
    format!("{}/plugin.wasm", server.uri()),
    format!("oci://{}/acme/plugin:1.0.0", server.address()),
  ] {
    inspect(isolated::moonlit(), &url, cache.path());
    inspect(moonlit(), &url, cache.path());
  }
}

#[test]
fn publishing_says_why_it_fails() {
  let reference = format!("oci://{UNUSED}/acme/plugin:1.0.0");
  let assert = moonlit()
    .args(["plugin", "publish", &reference, "--file"])
    .arg(fixtures::fixture("test_plugin.wasm"))
    .assert();
  assert_explained(assert, 3);
}

#[test]
fn a_registry_search_says_why_it_fails() {
  assert_explained(moonlit().args(["search", "git", "--registry", UNUSED]).assert(), 3);
}

#[test]
fn adding_from_a_registry_says_why_it_fails() {
  let dir = tempfile::tempdir().unwrap();
  let release = dir.path().join("release.yml");
  std::fs::write(&release, "name: demo\n").unwrap();
  let assert = moonlit()
    .args(["add", "acme/plugin", "--yes", "--registry", UNUSED, "-f"])
    .arg(&release)
    .assert();
  assert_explained(assert, 3);
}

fn write_release_with_uncached_plugin(release: &Path) {
  let yaml = format!(
    "name: demo\nplugins:\n  - name: tp\n    url: oci://{UNUSED}/acme/plugin:1.0.0\nstages:\n  build:\n    - run: tp.go\n"
  );
  std::fs::write(release, yaml).unwrap();
}

#[test]
fn updating_says_why_it_fails() {
  let dir = tempfile::tempdir().unwrap();
  let release = dir.path().join("release.yml");
  write_release_with_uncached_plugin(&release);
  assert_explained(moonlit().arg("update").arg("-f").arg(&release).assert(), 3);
}

#[test]
fn a_run_says_why_a_plugin_download_fails() {
  let dir = tempfile::tempdir().unwrap();
  let release = dir.path().join("release.yml");
  write_release_with_uncached_plugin(&release);
  let assert = moonlit().args(["run", "--output", "plain", "-f"]).arg(&release).assert();
  assert_explained(assert, 3);
}

async fn serve_incompatible_plugin(release: &Path) -> MockServer {
  let wasm = fixtures::fixture_bytes("test_plugin_v0_3.wasm");
  let server = MockServer::start().await;
  oci_mock::serve_plugin(&server, "acme/old", "1.0.0", &wasm, "moonlit:plugin@0.3.0").await;
  let yaml = format!(
    "name: demo\nplugins:\n  - name: old\n    url: oci://{}/acme/old:1.0.0\nstages:\n  build:\n    - run: old.go\n",
    server.address()
  );
  std::fs::write(release, yaml).unwrap();
  server
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_still_names_an_incompatible_plugin() {
  let dir = tempfile::tempdir().unwrap();
  let release = dir.path().join("release.yml");
  let _server = serve_incompatible_plugin(&release).await;
  let run = |mut command: isolated::Moonlit| {
    command
      .env("MOONLIT_CACHE_DIR", dir.path().join("cache"))
      .args(["run", "--output", "plain", "-f"])
      .arg(&release)
      .assert()
      .code(3)
      .stderr(contains("built for moonlit:plugin@0.3.0"))
  };
  // The first run fills the cache, so the second one needs a client only to look up a version to suggest.
  run(isolated::moonlit());
  let checked = run(moonlit());
  let stderr = String::from_utf8_lossy(&checked.get_output().stderr);
  assert_explanation(&stderr);
  assert!(stderr.contains("ca-certificates"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn doctor_says_why_it_cannot_look_up_a_version() {
  let dir = tempfile::tempdir().unwrap();
  let release = dir.path().join("release.yml");
  let _server = serve_incompatible_plugin(&release).await;
  let doctor = |mut command: isolated::Moonlit| {
    command
      .env("MOONLIT_CACHE_DIR", dir.path().join("cache"))
      .args(["doctor", "-f"])
      .arg(&release)
      .assert()
  };
  doctor(isolated::moonlit()).code(1);
  let checked = doctor(moonlit())
    .code(3)
    .stdout(contains("built for moonlit:plugin@0.3.0"))
    .stderr(contains("cannot reach the registry; nothing was changed"));
  assert_explanation(&String::from_utf8_lossy(&checked.get_output().stdout));
}

#[test]
fn signing_in_says_why_it_fails() {
  assert_explained(moonlit().args(["login", UNUSED]).assert(), 1);
}

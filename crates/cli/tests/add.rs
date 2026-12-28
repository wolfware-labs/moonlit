#[path = "support/fixtures.rs"]
mod fixtures;
#[path = "support/isolated.rs"]
mod isolated;
#[path = "support/oci_mock.rs"]
mod oci_mock;
#[cfg(unix)]
#[path = "support/terminal.rs"]
mod terminal;

use std::fs;

use fixtures::{fixture_bytes, fixture_url};
use predicates::str::contains;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const WORLD: &str = "moonlit:plugin@0.4.0";
const OLD_WORLD: &str = "moonlit:plugin@0.3.0";
const RELEASE: &str = "# demo pipeline\nname: demo\n\nstages:\n  build:\n    - run: test-plugin.log-and-output\n";

fn written_url(url: &str) -> String {
  if url.contains('\\') {
    format!("\"{}\"", url.replace('\\', "\\\\"))
  } else {
    url.to_string()
  }
}

struct Project {
  dir: TempDir,
  home: TempDir,
  cache: TempDir,
}

impl Project {
  fn new(release: &str) -> Self {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("release.yml"), release).unwrap();
    Self {
      dir,
      home: tempfile::tempdir().unwrap(),
      cache: tempfile::tempdir().unwrap(),
    }
  }

  fn release(&self) -> String {
    fs::read_to_string(self.dir.path().join("release.yml")).unwrap()
  }

  fn add(&self, args: &[&str]) -> assert_cmd::assert::Assert {
    isolated::moonlit()
      .current_dir(self.dir.path())
      .env("MOONLIT_HOME", self.home.path())
      .env("MOONLIT_CACHE_DIR", self.cache.path())
      .args(["--output", "plain", "add"])
      .args(args)
      .assert()
  }

  #[cfg(unix)]
  fn add_on_terminal(&self, args: &[&str], keys: &[u8]) -> (std::process::Output, String) {
    let (mut command, _dirs) = isolated::moonlit_process();
    command
      .current_dir(self.dir.path())
      .env("MOONLIT_HOME", self.home.path())
      .env("MOONLIT_CACHE_DIR", self.cache.path())
      .args(["--output", "plain", "add"])
      .args(args);
    terminal::run_on_terminal(command, keys)
  }
}

async fn mount(server: &MockServer, markers: &[&str], data: Value) {
  let mut mock = Mock::given(method("POST")).and(path("/graphql"));
  for marker in markers {
    mock = mock.and(body_string_contains(*marker));
  }
  mock
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": data })))
    .mount(server)
    .await;
}

async fn registry() -> MockServer {
  let server = MockServer::start().await;
  mount(
    &server,
    &["query versions("],
    json!({ "package": { "versions": [
      { "version": "1.0.0", "yanked": false, "status": "VERIFIED" },
      { "version": "1.1.0", "yanked": false, "status": "VERIFIED" },
      { "version": "2.0.0", "yanked": false, "status": "VERIFIED" }
    ] } }),
  )
  .await;
  for (version, world) in [("1.0.0", WORLD), ("1.1.0", WORLD), ("2.0.0", OLD_WORLD)] {
    mount(
      &server,
      &["query packageVersion(", &format!("\"version\":\"{version}\"")],
      json!({ "packageVersion": {
        "version": version,
        "worldVersion": world,
        "status": "VERIFIED",
        "middlewares": []
      } }),
    )
    .await;
  }
  let plugin = fixture_bytes("test_plugin.wasm");
  let old = fixture_bytes("test_plugin_v0_3.wasm");
  oci_mock::serve_plugin(&server, "acme/test-plugin", "1.1.0", &plugin, WORLD).await;
  oci_mock::serve_plugin(&server, "acme/test-plugin", "2.0.0", &old, OLD_WORLD).await;
  server
}

fn host(server: &MockServer) -> String {
  server.address().to_string()
}

#[test]
fn add_file_plugin_with_yes_writes_required_grants() {
  let project = Project::new(RELEASE);
  let url = fixture_url("test_plugin.wasm");

  let assert = project
    .add(&[&url, "--yes"])
    .success()
    .stdout(contains("This plugin wants to:"))
    .stdout(contains("Connect to the internet"))
    .stdout(contains("\"Calls the example API.\""))
    .stdout(contains("\n  release.yml\n  + plugins:\n"))
    .stdout(contains("Added test-plugin to release.yml."));
  let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
  assert!(stdout.find("Not requested:") < stdout.find("+ plugins:"), "{stdout}");

  let release = project.release();
  assert!(release.starts_with(RELEASE.split("stages:").next().unwrap()), "{release}");
  assert!(release.contains("  - name: test-plugin\n"), "{release}");
  assert!(release.contains(&format!("    url: {}\n", written_url(&url))), "{release}");
  assert!(release.contains("      network: [\"api.example.com\"]\n"), "{release}");
  assert!(!release.contains("exec:"), "{release}");
  assert!(
    release.ends_with("stages:\n  build:\n    - run: test-plugin.log-and-output\n"),
    "{release}"
  );
}

#[tokio::test(flavor = "multi_thread")]
async fn yes_grants_required_only() {
  let server = registry().await;
  let project = Project::new(RELEASE);

  project
    .add(&["acme/test-plugin", "--yes", "--registry", &server.uri()])
    .success()
    .stdout(contains("test-plugin 1.1.0"))
    .stdout(contains("Optional:"))
    .stdout(contains("Added test-plugin to release.yml."));

  let release = project.release();
  let url = format!("oci://{}/acme/test-plugin:1.1.0", host(&server));
  assert!(release.contains(&url), "{release}");
  assert!(release.contains("network: [\"api.example.com\"]"), "{release}");
  assert!(!release.contains("exec:"), "{release}");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_optional_grants_all() {
  let server = registry().await;
  let project = Project::new(RELEASE);

  project
    .add(&[
      "acme/test-plugin@1.1.0",
      "--yes",
      "--with-optional",
      "--registry",
      &server.uri(),
    ])
    .success();

  let release = project.release();
  assert!(release.contains("network: [\"api.example.com\"]"), "{release}");
  assert!(release.contains("exec: [\"git\"]"), "{release}");
}

#[tokio::test(flavor = "multi_thread")]
async fn pinned_version_for_another_world_fails() {
  let server = registry().await;
  let project = Project::new(RELEASE);

  project
    .add(&["acme/test-plugin@2.0.0", "--yes", "--registry", &server.uri()])
    .code(3)
    .stderr(contains(format!(
      "acme/test-plugin@2.0.0: built for {OLD_WORLD}, this CLI supports {WORLD}"
    )));

  assert_eq!(project.release(), RELEASE);
}

#[tokio::test(flavor = "multi_thread")]
async fn pinned_version_on_a_newer_contract_suggests_a_cli_upgrade() {
  let server = MockServer::start().await;
  mount(
    &server,
    &["query packageVersion(", "\"version\":\"2.0.0\""],
    json!({ "packageVersion": {
      "version": "2.0.0",
      "worldVersion": "moonlit:plugin@0.4.1",
      "status": "VERIFIED",
      "middlewares": []
    } }),
  )
  .await;
  let project = Project::new(RELEASE);

  project
    .add(&["acme/test-plugin@2.0.0", "--yes", "--registry", &server.uri()])
    .code(3)
    .stderr(contains(format!(
      "acme/test-plugin@2.0.0: built for moonlit:plugin@0.4.1, this CLI supports {WORLD} — upgrade the CLI"
    )));

  assert_eq!(project.release(), RELEASE);
}

#[test]
fn no_tty_without_yes_refuses() {
  let project = Project::new(RELEASE);

  project.add(&[&fixture_url("test_plugin.wasm")]).code(2).stderr(contains(
    "error: refusing to add a plugin without a terminal to confirm; pass --yes",
  ));

  assert_eq!(project.release(), RELEASE);
}

#[test]
fn add_old_world_plugin_fails() {
  let project = Project::new(RELEASE);

  project
    .add(&[&fixture_url("test_plugin_v0_3.wasm"), "--yes"])
    .code(3)
    .stderr(contains(OLD_WORLD))
    .stderr(contains(WORLD));

  assert_eq!(project.release(), RELEASE);
}

#[test]
fn add_name_collision_suggests_name_flag() {
  let release = format!(
    "name: demo\nplugins:\n  - name: test-plugin\n    url: {}\nstages:\n  build:\n    - run: test-plugin.echo\n",
    fixture_url("pdk_sample.wasm")
  );
  let project = Project::new(&release);
  let url = fixture_url("test_plugin.wasm");

  project
    .add(&[&url, "--yes"])
    .code(2)
    .stdout(predicates::str::is_empty())
    .stderr(contains("a plugin named 'test-plugin' is already declared"))
    .stderr(contains("--name"));
  assert_eq!(project.release(), release);

  project
    .add(&[&url, "--yes", "--name", "tp"])
    .success()
    .stdout(contains("Added tp to release.yml."));
  assert!(project.release().contains("  - name: tp\n"));
}

#[test]
fn add_of_a_url_already_declared_points_at_update_before_consent() {
  let url = fixture_url("test_plugin.wasm");
  let release = format!("name: demo\nplugins:\n  - name: other\n    url: {url}\nstages:\n  build:\n    - run: other.echo\n");
  let project = Project::new(&release);

  project
    .add(&[&url, "--yes"])
    .code(2)
    .stdout(predicates::str::is_empty())
    .stderr(contains("this plugin is already declared as 'other'"))
    .stderr(contains("moonlit update other"));
  assert_eq!(project.release(), release);
}

#[tokio::test(flavor = "multi_thread")]
async fn re_adding_a_declared_registry_plugin_points_at_update() {
  let server = registry().await;
  let release = format!(
    "name: demo\nplugins:\n  - name: test-plugin\n    url: oci://{}/acme/test-plugin:1.0.0\nstages:\n  build:\n    - run: test-plugin.echo\n",
    host(&server)
  );
  let project = Project::new(&release);

  let assert = project
    .add(&["acme/test-plugin", "--yes", "--registry", &server.uri()])
    .code(2)
    .stdout(predicates::str::is_empty())
    .stderr(contains("a plugin named 'test-plugin' is already declared"))
    .stderr(contains("moonlit update test-plugin"));
  let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
  assert!(!stderr.contains("--name"), "{stderr}");
  assert_eq!(project.release(), release);
}

#[test]
fn add_component_without_the_plugin_contract_fails_with_the_contract_message() {
  let project = Project::new(RELEASE);
  let path = project.dir.path().join("empty.wasm");
  fs::write(&path, [0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00]).unwrap();

  project
    .add(&[&format!("file://{}", path.display()), "--yes"])
    .code(3)
    .stderr(contains(format!(
      "built for an unknown plugin contract, this CLI supports {WORLD}"
    )));

  assert_eq!(project.release(), RELEASE);
}

#[test]
fn add_of_a_plugin_that_computes_forever_fails_with_the_plugins_name() {
  let project = Project::new(RELEASE);
  let path = project.dir.path().join("spins.wasm");
  let component = wat::parse_bytes(&fixture_bytes("spins_everywhere.wat")).unwrap().into_owned();
  fs::write(&path, component).unwrap();
  let url = format!("file://{}", path.display());

  project
    .add(&[&url, "--yes"])
    .code(3)
    .stderr(contains(format!("cannot load '{url}': ")))
    .stderr(contains("it did not finish within 5s"));

  assert_eq!(project.release(), RELEASE);
}

#[test]
fn add_into_a_release_file_without_stages_writes_the_plugin() {
  let project = Project::new("name: demo\n");
  let url = fixture_url("test_plugin.wasm");

  project
    .add(&[&url, "--yes"])
    .success()
    .stdout(contains("Added test-plugin to release.yml."));

  assert_eq!(
    project.release(),
    format!(
      "name: demo\nplugins:\n  - name: test-plugin\n    url: {}\n    permissions:\n      network: [\"api.example.com\"]\n",
      written_url(&url)
    )
  );
}

#[test]
fn add_refuses_plain_http_to_a_remote_registry() {
  let project = Project::new(RELEASE);

  project
    .add(&["acme/test-plugin", "--registry", "http://registry.invalid", "--yes"])
    .code(2)
    .stderr(contains("http://registry.invalid"));

  assert_eq!(project.release(), RELEASE);
}

#[cfg(unix)]
#[test]
fn on_a_terminal_yes_to_the_optional_grant_and_the_write_adds_both_grants() {
  let project = Project::new(RELEASE);

  let (output, _) = project.add_on_terminal(&[&fixture_url("test_plugin.wasm")], b"yy");

  let stdout = String::from_utf8(output.stdout).unwrap();
  assert_eq!(output.status.code(), Some(0), "{stdout}");
  assert!(stdout.contains("Added test-plugin to release.yml."), "{stdout}");
  let release = project.release();
  assert!(release.contains("network: [\"api.example.com\"]"), "{release}");
  assert!(release.contains("exec: [\"git\"]"), "{release}");
}

#[cfg(unix)]
#[test]
fn on_a_terminal_no_to_the_write_changes_nothing() {
  let project = Project::new(RELEASE);

  let (output, _) = project.add_on_terminal(&[&fixture_url("test_plugin.wasm")], b"yn");

  let stdout = String::from_utf8(output.stdout).unwrap();
  assert_eq!(output.status.code(), Some(1), "{stdout}");
  assert!(stdout.ends_with("Nothing changed.\n"), "{stdout}");
  assert_eq!(project.release(), RELEASE);
}

#[cfg(unix)]
#[test]
fn on_a_terminal_ctrl_c_at_a_prompt_changes_nothing() {
  let project = Project::new(RELEASE);

  let (output, _) = project.add_on_terminal(&[&fixture_url("test_plugin.wasm")], b"\x03");

  let stdout = String::from_utf8(output.stdout).unwrap();
  assert_eq!(output.status.code(), Some(1), "{stdout}");
  assert!(stdout.ends_with("Nothing changed.\n"), "{stdout}");
  assert_eq!(project.release(), RELEASE);
}

#[cfg(unix)]
#[test]
fn on_a_terminal_the_screen_and_the_diff_go_to_the_terminal_before_the_question() {
  let project = Project::new(RELEASE);

  let (output, screen) = project.add_on_terminal(&[&fixture_url("test_plugin.wasm")], b"yy");

  let stdout = String::from_utf8(output.stdout).unwrap();
  assert_eq!(output.status.code(), Some(0), "{stdout}");
  terminal::assert_shown_before(
    &screen,
    "Allow and add?",
    &[
      "This plugin wants to:",
      "Connect to the internet",
      "api.example.com",
      "release.yml\n  + plugins:",
    ],
  );
  for hidden in ["wants to", "Connect to the internet", "+ plugins:"] {
    assert!(!stdout.contains(hidden), "{hidden:?} leaked to stdout: {stdout}");
  }
  assert!(stdout.contains("Added test-plugin to release.yml."), "{stdout}");
}

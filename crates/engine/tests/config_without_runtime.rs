#![cfg(not(feature = "runtime"))]

use moonlit_engine::pipeline::config::{FilesystemAccess, PluginUrl, parse_config};
use moonlit_engine::sanitize::display_safe;

const RELEASE_YML: &str = include_str!("../benches/fixtures/release.yml");

#[test]
fn a_release_file_parses_without_the_plugin_runtime() {
  let config = parse_config(RELEASE_YML, "release.yml").expect("valid release file");

  assert_eq!(config.name, "acme-service");
  assert_eq!(config.arguments.get("version").map(String::as_str), Some("1.4.0"));
  assert_eq!(config.variables.get("registry").map(String::as_str), Some("ghcr.io/acme"));

  let plugins: Vec<&str> = config.plugins.value.iter().map(|p| p.name.as_str()).collect();
  assert_eq!(plugins, ["git", "changelog", "cargo", "docker", "github"]);
  let docker = &config.plugins.value[3];
  assert_eq!(
    docker.url.value,
    PluginUrl::Oci("oci://registry.moonlit.rs/wolfware/docker:3.2.0".to_string())
  );
  let permissions = docker.permissions.as_ref().expect("docker declares permissions");
  assert_eq!(permissions.network, ["ghcr.io"]);
  assert_eq!(permissions.filesystem, FilesystemAccess::ReadOnly);

  let stages: Vec<(&str, usize)> = config.stages.value.iter().map(|s| (s.name.as_str(), s.steps.len())).collect();
  assert_eq!(stages, [("prepare", 3), ("build", 3), ("release", 4)]);
  let image = &config.stages.value[1].steps[2];
  assert_eq!(
    (image.run.value.plugin.as_str(), image.run.value.middleware.as_str()),
    ("docker", "build")
  );
  assert_eq!(image.condition.as_deref(), Some("args.channel == 'stable'"));
}

#[test]
fn a_broken_release_file_reports_a_diagnostic_without_the_plugin_runtime() {
  let yaml = "plugins:\n  - name: tp\n    url: file://tp.wasm\nstages:\n  b:\n    - run: other.go\n";
  let diagnostic = parse_config(yaml, "release.yml").expect_err("the step names an undeclared plugin");
  assert_eq!(diagnostic.message(), "No plugin is declared with the alias 'other'.");
  let span = diagnostic.span().expect("the diagnostic points into the file");
  assert_eq!(&yaml[span.offset()..span.offset() + span.len()], "other.go");
}

#[test]
fn a_diagnostic_can_be_escaped_the_way_the_cli_does_without_the_plugin_runtime() {
  let yaml = "plugins:\n  - name: tp\n    url: file://tp.wasm\nstages:\n  b:\n    - run: \"\\e[2Jother.go\"\n";
  let diagnostic = parse_config(yaml, "release.yml").expect_err("the step names an undeclared plugin");
  assert_eq!(diagnostic.message(), "No plugin is declared with the alias '\u{1b}[2Jother'.");
  let shown = display_safe(diagnostic.message());
  assert_eq!(shown, "No plugin is declared with the alias '\\x1b[2Jother'.");
  assert!(!shown.chars().any(char::is_control), "{shown:?}");
}

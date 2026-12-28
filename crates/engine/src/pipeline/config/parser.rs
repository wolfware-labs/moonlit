use crate::pipeline::config::fields::{Field, fields};
use crate::pipeline::config::model::{PluginDeclaration, PluginUrl, Run, Stage, Step};
use crate::pipeline::config::source::ConfigSource;
use crate::pipeline::config::span::{Span, Spanned};
use crate::pipeline::config::tree::{Node, NodeValue};
use crate::pipeline::config::{ConfigDiagnostic, ConfigMap, FilesystemAccess, Permissions, PipelineConfig, tree};
use indexmap::IndexMap;
use std::time::Duration;

pub fn parse_config(yaml: &str, source_name: &str) -> Result<PipelineConfig, ConfigDiagnostic> {
  let config = parse_config_unvalidated(yaml, source_name)?;
  validate(&config, &ConfigSource::new(yaml, source_name))?;
  Ok(config)
}

/// Parses a release file without the checks that need the whole file, such as every stage
/// referring to a declared plugin.
pub fn parse_config_unvalidated(yaml: &str, source_name: &str) -> Result<PipelineConfig, ConfigDiagnostic> {
  let src = ConfigSource::new(yaml, source_name);
  let tree = tree::build_tree(&src)?;
  Ok(cleanup(convert(&tree, &src)?))
}

fn convert(root: &Node, src: &ConfigSource) -> Result<PipelineConfig, ConfigDiagnostic> {
  let mut config = create_empty(root.span);
  if matches!(root.value, NodeValue::Null) {
    return Ok(config);
  }

  for field in fields(root, "the release configuration", src)? {
    match field.key {
      "name" => field.text("a name", src)?.clone_into(&mut config.name),
      "arguments" => config.arguments = string_map(&field, src)?,
      "variables" => config.variables = string_map(&field, src)?,
      "plugins" => config.plugins = convert_plugins(&field, src)?,
      "stages" => config.stages = convert_stages(&field, src)?,
      other => return Err(ConfigDiagnostic::unknown_key(src, other, "configuration", field.key_span)),
    }
  }
  Ok(config)
}

#[must_use]
fn cleanup(mut config: PipelineConfig) -> PipelineConfig {
  config.name = config.name.trim().to_string();
  config
}

fn validate(config: &PipelineConfig, src: &ConfigSource) -> Result<(), ConfigDiagnostic> {
  if config.stages.value.is_empty() {
    return Err(ConfigDiagnostic::no_stages(src));
  }
  if config.plugins.value.is_empty() {
    return Err(ConfigDiagnostic::no_plugins(src, Some(config.plugins.span)));
  }
  let mut seen = std::collections::HashSet::new();
  for plugin in &config.plugins.value {
    if !seen.insert(plugin.name.as_str()) {
      return Err(ConfigDiagnostic::duplicate_plugin(src, &plugin.name, config.plugins.span));
    }
  }
  for step in config.stages.value.iter().flat_map(|stage| &stage.steps) {
    let plugin = &step.run.value.plugin;
    if !seen.contains(plugin.as_str()) {
      return Err(ConfigDiagnostic::plugin_not_found(src, plugin, step.run.span));
    }
  }
  Ok(())
}

#[must_use]
fn create_empty(span: Span) -> PipelineConfig {
  PipelineConfig {
    name: String::new(),
    arguments: IndexMap::new(),
    variables: IndexMap::new(),
    plugins: Spanned::new(Vec::new(), span),
    stages: Spanned::new(Vec::new(), span),
  }
}

fn string_map(field: &Field, src: &ConfigSource) -> Result<IndexMap<String, String>, ConfigDiagnostic> {
  let mut out = IndexMap::new();
  for entry in field.mapping("a mapping", src)? {
    if !matches!(entry.value.value, NodeValue::Null) {
      out.insert(entry.key.to_owned(), entry.text("a string", src)?.to_owned());
    }
  }
  Ok(out)
}

fn convert_plugins(field: &Field, src: &ConfigSource) -> Result<Spanned<Vec<PluginDeclaration>>, ConfigDiagnostic> {
  let items = field.sequence("a sequence of plugins", src)?;
  let mut plugins = Vec::with_capacity(items.len());
  for item in items {
    plugins.push(convert_plugin(item, src)?);
  }
  Ok(Spanned::new(plugins, field.value.span))
}

fn convert_plugin(node: &Node, src: &ConfigSource) -> Result<PluginDeclaration, ConfigDiagnostic> {
  let mut name = String::new();
  let mut url = None;
  let mut config = ConfigMap::new();
  let mut permissions = None;
  let mut permissions_span = None;

  for field in fields(node, "a plugin", src)? {
    match field.key {
      "name" => field.text("a name", src)?.clone_into(&mut name),
      "url" => url = Some(convert_url(&field, src)?),
      "config" => config = field.config_map(src)?,
      "permissions" => {
        permissions = Some(convert_permissions(&field, src)?);
        permissions_span = Some(Span::new(field.key_span.start, content_end(field.value, src.yaml)));
      }
      other => return Err(ConfigDiagnostic::unknown_key(src, other, "plugin", field.key_span)),
    }
  }

  let Some(url) = url else {
    return Err(ConfigDiagnostic::missing_url(src, &name, node.span));
  };
  Ok(PluginDeclaration {
    name,
    url,
    config,
    permissions,
    span: Span::new(item_start(node.span.start, src.yaml), content_end(node, src.yaml)),
    permissions_span,
  })
}

#[must_use]
fn item_start(start: usize, yaml: &str) -> usize {
  let mut end = start;
  for line in yaml[..start].rsplit('\n') {
    let line_start = end - line.len();
    let code = line.find(" #").map_or(line, |i| &line[..i]);
    let code = if code.trim_start().starts_with('#') { "" } else { code }.trim_end();
    if code.ends_with('-') {
      return line_start + code.len() - 1;
    }
    if !code.trim_start().is_empty() {
      return start;
    }
    end = line_start.saturating_sub(1);
  }
  start
}

#[must_use]
fn content_end(node: &Node, yaml: &str) -> usize {
  let text = &yaml[node.span.start..node.span.end];
  let block = !text.starts_with(['[', '{', '*']);
  match &node.value {
    NodeValue::Seq(items) if block => items.last().map_or(node.span.start, |item| content_end(item, yaml)),
    NodeValue::Map(entries) if block => entries.last().map_or(node.span.start, |(key, value)| {
      if matches!(value.value, NodeValue::Null) {
        content_end(key, yaml)
      } else {
        content_end(value, yaml)
      }
    }),
    NodeValue::Scalar(_) => node.span.start + text.trim_end_matches([' ', '\t', '\r']).len(),
    _ => node.span.start + text.trim_end().len(),
  }
}

fn convert_url(field: &Field, src: &ConfigSource) -> Result<Spanned<PluginUrl>, ConfigDiagnostic> {
  let raw = field.text("a plugin URL", src)?;
  let scheme = raw.split_once("://").map(|(s, _)| s.to_lowercase());
  let url = match scheme.as_deref() {
    Some("oci") => PluginUrl::Oci(raw.to_owned()),
    Some("file") => PluginUrl::File(raw.to_owned()),
    Some("http") => PluginUrl::Http(raw.to_owned()),
    Some("https") => PluginUrl::Https(raw.to_owned()),
    _ => return Err(ConfigDiagnostic::invalid_url(src, raw, field.value.span)),
  };
  Ok(Spanned::new(url, field.value.span))
}

fn convert_permissions(field: &Field, src: &ConfigSource) -> Result<Permissions, ConfigDiagnostic> {
  let mut permissions = Permissions::deny();
  for grant in field.mapping("a mapping", src)? {
    match grant.key {
      "network" => permissions.network = grant.text_list(src)?,
      "exec" => permissions.exec = grant.text_list(src)?,
      "env" => permissions.env = grant.text_list(src)?,
      "filesystem" => {
        let raw = grant.text("a filesystem access level", src)?;
        permissions.filesystem =
          parse_fs(raw).ok_or_else(|| ConfigDiagnostic::invalid_filesystem(src, raw, grant.value.span))?;
      }
      other => return Err(ConfigDiagnostic::unknown_key(src, other, "permissions", grant.key_span)),
    }
  }
  Ok(permissions)
}

#[must_use]
fn parse_fs(raw: &str) -> Option<FilesystemAccess> {
  match raw.to_lowercase().as_str() {
    "none" => Some(FilesystemAccess::None),
    "read-only" | "readonly" => Some(FilesystemAccess::ReadOnly),
    "read-write" | "readwrite" => Some(FilesystemAccess::ReadWrite),
    _ => None,
  }
}

fn convert_stages(field: &Field, src: &ConfigSource) -> Result<Spanned<Vec<Stage>>, ConfigDiagnostic> {
  let entries = field.mapping("a mapping of stages", src)?;
  let mut stages = Vec::with_capacity(entries.len());
  for stage in entries {
    let items = stage.sequence("a sequence of steps", src)?;
    let mut steps = Vec::with_capacity(items.len());
    for item in items {
      steps.push(convert_step(item, src)?);
    }
    stages.push(Stage {
      name: stage.key.to_owned(),
      steps,
    });
  }
  Ok(Spanned::new(stages, field.value.span))
}

fn convert_step(node: &Node, src: &ConfigSource) -> Result<Step, ConfigDiagnostic> {
  let mut name = String::new();
  let mut run = None;
  let mut condition = None;
  let mut halt_if = None;
  let mut continue_on_error = false;
  let mut cpu_time_limit = None;
  let mut config = ConfigMap::new();

  for field in fields(node, "a step", src)? {
    match field.key {
      "name" => field.text("a name", src)?.clone_into(&mut name),
      "run" => run = Some(convert_run(&field, src)?),
      "condition" => condition = Some(field.text("an expression", src)?.to_owned()),
      "haltIf" => halt_if = Some(field.text("an expression", src)?.to_owned()),
      "continueOnError" => continue_on_error = parse_bool(&field, src)?,
      "cpuTimeLimit" => cpu_time_limit = Some(parse_duration(&field, src)?),
      "config" => config = field.config_map(src)?,
      other => return Err(ConfigDiagnostic::unknown_key(src, other, "step", field.key_span)),
    }
  }

  let Some(run) = run else {
    return Err(ConfigDiagnostic::missing_run(src, &name, node.span));
  };
  Ok(Step {
    name,
    run,
    condition,
    halt_if,
    continue_on_error,
    cpu_time_limit,
    config,
  })
}

fn convert_run(field: &Field, src: &ConfigSource) -> Result<Spanned<Run>, ConfigDiagnostic> {
  let raw = field.text("a 'plugin.middleware' reference", src)?;
  match raw.split_once('.') {
    Some((plugin, middleware)) if !plugin.is_empty() && !middleware.is_empty() => Ok(Spanned::new(
      Run {
        plugin: plugin.to_string(),
        middleware: middleware.to_string(),
      },
      field.value.span,
    )),
    _ => Err(ConfigDiagnostic::invalid_run(src, raw, field.value.span)),
  }
}

fn parse_bool(field: &Field, src: &ConfigSource) -> Result<bool, ConfigDiagnostic> {
  let raw = field.text("'true' or 'false'", src)?;
  match raw.to_lowercase().as_str() {
    "true" => Ok(true),
    "false" => Ok(false),
    _ => Err(ConfigDiagnostic::invalid_bool(src, field.key, raw, field.value.span)),
  }
}

fn parse_duration(field: &Field, src: &ConfigSource) -> Result<Duration, ConfigDiagnostic> {
  let raw = field.text("a duration", src)?;
  match humantime::parse_duration(raw) {
    Ok(duration) if !duration.is_zero() => Ok(duration),
    _ => Err(ConfigDiagnostic::invalid_duration(src, field.key, raw, field.value.span)),
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::pipeline::config::limits::MAX_DEPTH;
  use crate::pipeline::config::model::ConfigValue;
  use miette::Diagnostic;

  const PLUGINS: &str = "plugins:\n  - name: tp\n    url: file://tp.wasm\n";
  const STAGES: &str = "stages:\n  build:\n    - name: s1\n      run: tp.go\n";

  fn parse(yaml: &str) -> PipelineConfig {
    parse_config(yaml, "release.yml").expect("valid configuration")
  }

  fn error(yaml: &str) -> ConfigDiagnostic {
    parse_config(yaml, "release.yml").expect_err("invalid configuration")
  }

  fn underlined<'a>(yaml: &'a str, diagnostic: &ConfigDiagnostic) -> &'a str {
    let span = diagnostic.span().expect("diagnostic carries a span");
    &yaml[span.offset()..span.offset() + span.len()]
  }

  fn label(diagnostic: &ConfigDiagnostic) -> String {
    diagnostic
      .labels()
      .and_then(|mut labels| labels.next())
      .and_then(|label| label.label().map(str::to_string))
      .expect("diagnostic carries a label")
  }

  fn with_plugins_and_stages(extra: &str) -> String {
    format!("{extra}{PLUGINS}{STAGES}")
  }

  fn step_yaml(step_body: &str) -> String {
    format!("{PLUGINS}stages:\n  build:\n    - name: s1\n      run: tp.go\n{step_body}")
  }

  fn plugin_yaml(plugin_body: &str) -> String {
    format!("plugins:\n  - name: tp\n    url: file://tp.wasm\n{plugin_body}{STAGES}")
  }

  #[test]
  fn parses_every_top_level_section() {
    let yaml = "name: '  demo  '\narguments:\n  version: '1.0'\n  skipped: ~\nvariables:\n  region: eu\n";
    let config = parse(&with_plugins_and_stages(yaml));

    assert_eq!(config.name, "demo");
    assert_eq!(config.arguments.get("version").map(String::as_str), Some("1.0"));
    assert!(!config.arguments.contains_key("skipped"));
    assert_eq!(config.variables.get("region").map(String::as_str), Some("eu"));
    assert_eq!(config.plugins.value.len(), 1);
    assert_eq!(config.stages.value[0].name, "build");
  }

  #[test]
  fn parses_plugin_urls_by_scheme() {
    let yaml = "plugins:\n  - name: a\n    url: oci://reg/a:1\n  - name: b\n    url: file://b.wasm\n  - name: c\n    url: http://host/c.wasm\n  - name: d\n    url: HTTPS://host/d.wasm\nstages:\n  build:\n    - run: a.go\n";
    let config = parse(yaml);
    let urls: Vec<_> = config.plugins.value.iter().map(|p| p.url.value.clone()).collect();

    assert_eq!(
      urls,
      vec![
        PluginUrl::Oci("oci://reg/a:1".into()),
        PluginUrl::File("file://b.wasm".into()),
        PluginUrl::Http("http://host/c.wasm".into()),
        PluginUrl::Https("HTTPS://host/d.wasm".into()),
      ]
    );
  }

  #[test]
  fn parses_plugin_config_into_a_nested_value_tree() {
    let yaml =
      plugin_yaml("    config:\n      token: abc\n      list: [x, ~]\n      nested:\n        deep: 1\n      empty: ~\n");
    let config = parse(&yaml);
    let plugin_config = &config.plugins.value[0].config;

    let values = |value: &ConfigValue| match value {
      ConfigValue::List(items) => items.iter().map(|item| item.value.clone()).collect(),
      ConfigValue::Map(entries) => entries.values().map(|entry| entry.value.clone()).collect(),
      other => vec![other.clone()],
    };

    assert_eq!(values(&plugin_config["token"].value), vec![ConfigValue::String("abc".into())]);
    assert_eq!(
      values(&plugin_config["list"].value),
      vec![ConfigValue::String("x".into()), ConfigValue::Null]
    );
    assert_eq!(values(&plugin_config["nested"].value), vec![ConfigValue::String("1".into())]);
    assert_eq!(plugin_config["empty"].value, ConfigValue::Null);
    assert_eq!(plugin_config.len(), 4);
  }

  #[test]
  fn a_repeated_key_inside_config_keeps_the_last_value() {
    let yaml = plugin_yaml("    config:\n      key: first\n      key: last\n      nested: {key: a, key: b}\n");
    let config = parse(&yaml);
    let values = &config.plugins.value[0].config;
    assert_eq!(values["key"].value, ConfigValue::String("last".into()));
    let ConfigValue::Map(nested) = &values["nested"].value else {
      panic!("expected a nested map")
    };
    assert_eq!(nested["key"].value, ConfigValue::String("b".into()));
  }

  #[test]
  fn plugin_without_permissions_leaves_them_unset() {
    let config = parse(&with_plugins_and_stages(""));
    assert_eq!(config.plugins.value[0].permissions, None);
  }

  #[test]
  fn plugin_spans_cover_the_item_and_its_permissions() {
    let yaml = "plugins:\n  # first\n  - name: a\n    url: 'file://a.wasm'  # pinned\n    permissions:\n      exec:\n        - git\n      network: [x]  # note\n\n  # second\n  - name: b\n    url: \"file://b.wasm\"\n    config:\n      deep:\n        level: 1\n# end\nstages:\n  s:\n    - run: a.go\n";
    let config = parse(yaml);
    let [a, b] = &config.plugins.value[..] else {
      panic!("two plugins")
    };
    let text = |span: Span| &yaml[span.start..span.end];

    assert_eq!(
      text(a.span),
      "- name: a\n    url: 'file://a.wasm'  # pinned\n    permissions:\n      exec:\n        - git\n      network: [x]"
    );
    assert_eq!(
      a.permissions_span.map(text),
      Some("permissions:\n      exec:\n        - git\n      network: [x]")
    );
    assert_eq!(text(a.url.span), "'file://a.wasm'");
    assert_eq!(
      text(b.span),
      "- name: b\n    url: \"file://b.wasm\"\n    config:\n      deep:\n        level: 1"
    );
    assert_eq!(b.permissions_span, None);
    assert_eq!(text(b.url.span), "\"file://b.wasm\"");
  }

  #[test]
  fn plugin_span_starts_at_a_dash_on_an_earlier_line() {
    for item in [
      "  -\n    name: a\n",
      "  - # note\n    name: a\n",
      "  -   # note\n\n    # more\n    name: a\n",
    ] {
      let yaml = format!("plugins:\n{item}    url: file://a.wasm\nstages:\n  s:\n    - run: a.go\n");
      let config = parse(&yaml);
      let span = config.plugins.value[0].span;
      assert_eq!(span.start, "plugins:\n  ".len(), "{item:?}");
      assert!(yaml[span.start..span.end].ends_with("url: file://a.wasm"), "{item:?}");
    }
  }

  #[test]
  fn plugin_span_ends_where_its_last_value_ends() {
    let stages = "stages:\n  s:\n    - run: a.go\n";
    for (body, end) in [
      ("    permissions:\n      exec:\n        - git\n  # trailing\n", "- git"),
      ("    config: {x: 1}  # c\n", "{x: 1}"),
      ("    config:\n      note: |+\n        a\n\n\n", "a\n\n"),
    ] {
      let yaml = format!("plugins:\n  - name: a\n    url: file://a.wasm\n{body}{stages}");
      let config = parse(&yaml);
      let span = config.plugins.value[0].span;
      assert!(yaml[span.start..span.end].ends_with(end), "{:?}", &yaml[span.start..span.end]);
    }
  }

  #[test]
  fn flow_plugin_span_starts_at_its_brace() {
    let yaml = "name: a-\nplugins: [{name: a, url: file://a.wasm}]\nstages:\n  s:\n    - run: a.go\n";
    let config = parse(yaml);
    let span = config.plugins.value[0].span;
    assert!(yaml[span.start..].starts_with("{name: a"), "{:?}", &yaml[span.start..]);
  }

  #[test]
  fn unvalidated_parse_accepts_a_stage_running_an_undeclared_plugin() {
    let yaml = "plugins:\n  - name: a\n    url: file://a.wasm\nstages:\n  s:\n    - run: b.go\n";
    assert!(parse_config(yaml, "release.yml").is_err());
    let config = parse_config_unvalidated(yaml, "release.yml").expect("structure");
    assert_eq!(config.plugins.value[0].name, "a");
    assert!(parse_config_unvalidated("plugins: [\n", "release.yml").is_err());
  }

  #[test]
  fn parses_permissions_lists_and_filesystem_levels() {
    let yaml = plugin_yaml(
      "    permissions:\n      network: [api.example.com, '*.acme.io']\n      exec: git\n      env: []\n      filesystem: Read-Only\n",
    );
    let permissions = parse(&yaml).plugins.value[0].permissions.clone().expect("permissions");

    assert_eq!(permissions.network, vec!["api.example.com", "*.acme.io"]);
    assert_eq!(permissions.exec, vec!["git"]);
    assert!(permissions.env.is_empty());
    assert_eq!(permissions.filesystem, FilesystemAccess::ReadOnly);
  }

  #[test]
  fn a_permission_that_is_not_listed_stays_denied() {
    let yaml = plugin_yaml("    permissions:\n      network: [api.example.com]\n");
    let permissions = parse(&yaml).plugins.value[0].permissions.clone().expect("permissions");

    assert_eq!(permissions.network, ["api.example.com"]);
    assert!(permissions.exec.is_empty());
    assert!(permissions.env.is_empty());
    assert_eq!(permissions.filesystem, FilesystemAccess::None);
  }

  #[test]
  fn filesystem_accepts_every_spelling() {
    for (raw, expected) in [
      ("none", FilesystemAccess::None),
      ("readonly", FilesystemAccess::ReadOnly),
      ("read-only", FilesystemAccess::ReadOnly),
      ("readwrite", FilesystemAccess::ReadWrite),
      ("READ-WRITE", FilesystemAccess::ReadWrite),
    ] {
      let yaml = plugin_yaml(&format!("    permissions:\n      filesystem: {raw}\n"));
      let permissions = parse(&yaml).plugins.value[0].permissions.clone().expect("permissions");
      assert_eq!(permissions.filesystem, expected, "{raw}");
    }
  }

  #[test]
  fn parses_every_step_field() {
    let yaml = step_yaml(
      "      condition: args.version != ''\n      haltIf: output.s1.done == 'true'\n      continueOnError: 'TRUE'\n      config:\n        level: high\n    - name: s2\n      run: tp.other\n      continueOnError: false\n",
    );
    let config = parse(&yaml);
    let steps = &config.stages.value[0].steps;

    assert_eq!(steps[0].name, "s1");
    assert_eq!(steps[0].run.value.plugin, "tp");
    assert_eq!(steps[0].run.value.middleware, "go");
    assert_eq!(steps[0].condition.as_deref(), Some("args.version != ''"));
    assert_eq!(steps[0].halt_if.as_deref(), Some("output.s1.done == 'true'"));
    assert!(steps[0].continue_on_error);
    assert_eq!(steps[0].config["level"].value, ConfigValue::String("high".into()));
    assert!(!steps[1].continue_on_error);
    assert_eq!(steps[1].condition, None);
  }

  #[test]
  fn step_without_name_gets_an_empty_name() {
    let config = parse(&format!("{PLUGINS}stages:\n  build:\n    - run: tp.go\n"));
    assert_eq!(config.stages.value[0].steps[0].name, "");
  }

  #[test]
  fn keeps_stage_order() {
    let yaml = format!("{PLUGINS}stages:\n  deploy:\n    - run: tp.a\n  build:\n    - run: tp.c\n");
    let names: Vec<_> = parse(&yaml).stages.value.iter().map(|s| s.name.clone()).collect();
    assert_eq!(names, vec!["deploy", "build"]);
  }

  #[test]
  fn quoted_null_stays_a_string_and_tilde_is_null() {
    let config = parse(&with_plugins_and_stages(
      "variables:\n  quoted: 'null'\n  tilde: ~\n  word: NULL\n",
    ));
    assert_eq!(config.variables.get("quoted").map(String::as_str), Some("null"));
    assert!(!config.variables.contains_key("tilde"));
    assert!(!config.variables.contains_key("word"));
  }

  #[test]
  fn aliases_reuse_the_anchored_value() {
    let yaml = format!(
      "variables: &shared\n  region: eu\narguments: *shared\n{PLUGINS}stages:\n  build: &steps\n    - run: tp.go\n  again: *steps\n"
    );
    let config = parse(&yaml);
    assert_eq!(config.arguments.get("region").map(String::as_str), Some("eu"));
    assert_eq!(config.stages.value[1].steps[0].run.value.middleware, "go");
  }

  #[test]
  fn anchored_scalar_can_be_aliased() {
    let config = parse(&with_plugins_and_stages("name: &n demo\nvariables:\n  copy: *n\n"));
    assert_eq!(config.variables.get("copy").map(String::as_str), Some("demo"));
  }

  #[test]
  fn document_markers_are_accepted() {
    let config = parse(&format!("---\n{PLUGINS}{STAGES}...\n"));
    assert_eq!(config.stages.value.len(), 1);
  }

  #[test]
  fn empty_document_has_no_stages() {
    let diagnostic = error("");
    assert_eq!(
      diagnostic.message(),
      "No stages defined. A pipeline needs at least one stage."
    );
    assert!(diagnostic.span().is_none());
  }

  #[test]
  fn null_document_has_no_stages() {
    let diagnostic = error("~\n");
    assert_eq!(
      diagnostic.message(),
      "No stages defined. A pipeline needs at least one stage."
    );
  }

  #[test]
  fn root_must_be_a_mapping() {
    let yaml = "- a\n- b\n";
    let diagnostic = error(yaml);
    assert_eq!(diagnostic.message(), "Expected a mapping for the release configuration.");
    assert_eq!(label(&diagnostic), "expected a mapping");
  }

  #[test]
  fn empty_collections_keep_their_own_message() {
    assert_eq!(
      error(&format!("{PLUGINS}stages: {{}}\n")).message(),
      "No stages defined. A pipeline needs at least one stage."
    );
    assert_eq!(
      error(&format!("plugins: []\n{STAGES}")).message(),
      "No plugins declared. Every step runs a middleware from a plugin, so at least one is required."
    );
  }

  #[test]
  fn missing_plugins_are_reported_at_the_plugins_span() {
    let diagnostic = error(STAGES);
    assert_eq!(
      diagnostic.message(),
      "No plugins declared. Every step runs a middleware from a plugin, so at least one is required."
    );
    assert_eq!(label(&diagnostic), "define at least one plugin");
  }

  #[test]
  fn duplicate_plugin_names_are_rejected() {
    let yaml = format!("{PLUGINS}  - name: tp\n    url: file://other.wasm\n{STAGES}");
    let diagnostic = error(&yaml);
    assert_eq!(
      diagnostic.message(),
      "Duplicate plugin name 'tp'. Plugin names must be unique."
    );
    assert_eq!(label(&diagnostic), "duplicate plugin name");
  }

  #[test]
  fn undeclared_plugin_is_underlined_at_the_run_entry() {
    let yaml = format!("{PLUGINS}stages:\n  build:\n    - run: other.go\n");
    let diagnostic = error(&yaml);
    assert_eq!(diagnostic.message(), "No plugin is declared with the alias 'other'.");
    assert_eq!(underlined(&yaml, &diagnostic), "other.go");
    assert_eq!(label(&diagnostic), "unknown plugin");
  }

  #[test]
  fn duplicate_keys_are_rejected_at_every_level() {
    let cases = [
      with_plugins_and_stages("name: a\nname: b\n"),
      plugin_yaml("    url: file://again.wasm\n"),
      plugin_yaml("    permissions:\n      exec: [a]\n      exec: [b]\n"),
      step_yaml("      run: tp.again\n"),
      format!("{PLUGINS}{STAGES}  build:\n    - run: tp.again\n"),
      with_plugins_and_stages("arguments:\n  target: a\n  target: b\n"),
      with_plugins_and_stages("variables:\n  region: a\n  region: b\n"),
    ];
    for yaml in &cases {
      let diagnostic = error(yaml);
      assert!(diagnostic.message().starts_with("Duplicate key '"));
      assert_eq!(label(&diagnostic), "duplicate key");
    }
  }

  #[test]
  fn duplicate_key_underlines_the_second_occurrence() {
    let yaml = with_plugins_and_stages("name: a\nname: b\n");
    let diagnostic = error(&yaml);
    assert_eq!(diagnostic.message(), "Duplicate key 'name'.");
    let span = diagnostic.span().expect("span");
    assert_eq!(span.offset(), "name: a\n".len());
  }

  #[test]
  fn unknown_keys_are_rejected_at_every_level() {
    let cases = [
      (with_plugins_and_stages("nmae: x\n"), "Unknown configuration key 'nmae'."),
      (plugin_yaml("    urls: x\n"), "Unknown plugin key 'urls'."),
      (
        plugin_yaml("    permissions:\n      disk: x\n"),
        "Unknown permissions key 'disk'.",
      ),
      (step_yaml("      conditon: x\n"), "Unknown step key 'conditon'."),
    ];
    for (yaml, message) in &cases {
      let diagnostic = error(yaml);
      assert_eq!(diagnostic.message(), *message);
      assert_eq!(label(&diagnostic), "unknown key");
    }
  }

  fn wrong_permission_shapes() -> [(String, &'static str, &'static str); 7] {
    [
      (
        plugin_yaml("    permissions:\n      network: {git: true}\n"),
        "Key 'network' expects a string or a sequence of strings, but has a mapping.",
        "{git: true}",
      ),
      (
        plugin_yaml("    permissions:\n      exec: {git: true}\n"),
        "Key 'exec' expects a string or a sequence of strings, but has a mapping.",
        "{git: true}",
      ),
      (
        plugin_yaml("    permissions:\n      env: {git: true}\n"),
        "Key 'env' expects a string or a sequence of strings, but has a mapping.",
        "{git: true}",
      ),
      (
        plugin_yaml("    permissions:\n      exec: [git, [sh]]\n"),
        "Key 'exec' expects a string in each item, but has a sequence.",
        "[sh]",
      ),
      (
        plugin_yaml("    permissions: [network]\n"),
        "Key 'permissions' expects a mapping, but has a sequence.",
        "[network]",
      ),
      (
        plugin_yaml("    permissions: all\n"),
        "Key 'permissions' expects a mapping, but has a single value.",
        "all",
      ),
      (
        plugin_yaml("    permissions:\n      filesystem: [read-write]\n"),
        "Key 'filesystem' expects a filesystem access level, but has a sequence.",
        "[read-write]",
      ),
    ]
  }

  #[test]
  fn a_field_of_the_wrong_shape_is_refused() {
    let cases = [
      (
        step_yaml("      condition: [false]\n"),
        "Key 'condition' expects an expression, but has a sequence.",
        "[false]",
      ),
      (
        step_yaml("      condition: {a: false}\n"),
        "Key 'condition' expects an expression, but has a mapping.",
        "{a: false}",
      ),
      (
        step_yaml("      haltIf: [true]\n"),
        "Key 'haltIf' expects an expression, but has a sequence.",
        "[true]",
      ),
      (
        step_yaml("      haltIf: {a: true}\n"),
        "Key 'haltIf' expects an expression, but has a mapping.",
        "{a: true}",
      ),
      (
        step_yaml("      config: oops\n"),
        "Key 'config' expects a mapping, but has a single value.",
        "oops",
      ),
      (
        plugin_yaml("    config: oops\n"),
        "Key 'config' expects a mapping, but has a single value.",
        "oops",
      ),
      (
        step_yaml("      config: [a]\n"),
        "Key 'config' expects a mapping, but has a sequence.",
        "[a]",
      ),
      (
        format!("plugins: {{tp: x}}\n{STAGES}"),
        "Key 'plugins' expects a sequence of plugins, but has a mapping.",
        "{tp: x}",
      ),
      (
        format!("{PLUGINS}stages: [build]\n"),
        "Key 'stages' expects a mapping of stages, but has a sequence.",
        "[build]",
      ),
      (
        format!("{PLUGINS}stages:\n  build: {{run: tp.go}}\n"),
        "Key 'build' expects a sequence of steps, but has a mapping.",
        "{run: tp.go}",
      ),
      (
        with_plugins_and_stages("arguments: scalar\n"),
        "Key 'arguments' expects a mapping, but has a single value.",
        "scalar",
      ),
      (
        with_plugins_and_stages("variables: scalar\n"),
        "Key 'variables' expects a mapping, but has a single value.",
        "scalar",
      ),
      (
        with_plugins_and_stages("name: [a]\n"),
        "Key 'name' expects a name, but has a sequence.",
        "[a]",
      ),
      (
        format!("plugins:\n  - name: [a]\n    url: file://tp.wasm\n{STAGES}"),
        "Key 'name' expects a name, but has a sequence.",
        "[a]",
      ),
      (
        format!("{PLUGINS}stages:\n  build:\n    - name: [a]\n      run: tp.go\n"),
        "Key 'name' expects a name, but has a sequence.",
        "[a]",
      ),
      (
        format!("plugins:\n  - name: tp\n    url: [a]\n{STAGES}"),
        "Key 'url' expects a plugin URL, but has a sequence.",
        "[a]",
      ),
      (
        format!("{PLUGINS}stages:\n  build:\n    - run: [tp.go]\n"),
        "Key 'run' expects a 'plugin.middleware' reference, but has a sequence.",
        "[tp.go]",
      ),
      (
        step_yaml("      continueOnError: [true]\n"),
        "Key 'continueOnError' expects 'true' or 'false', but has a sequence.",
        "[true]",
      ),
    ];
    for (yaml, message, value) in cases.iter().chain(&wrong_permission_shapes()) {
      let diagnostic = error(yaml);
      assert_eq!(diagnostic.message(), *message, "{yaml}");
      assert_eq!(underlined(yaml, &diagnostic), *value, "{yaml}");
    }
  }

  #[test]
  fn a_key_that_is_not_text_is_refused() {
    let list_keys = [
      with_plugins_and_stages("? [a]\n: b\n"),
      plugin_yaml("    ? [a]\n    : b\n"),
      plugin_yaml("    permissions:\n      ? [a]\n      : b\n"),
      step_yaml("      ? [a]\n      : b\n"),
      with_plugins_and_stages("arguments:\n  ? [a]\n  : b\n"),
      with_plugins_and_stages("variables:\n  ? [a]\n  : b\n"),
      format!("{PLUGINS}stages:\n  ? [a]\n  : - run: tp.go\n"),
      plugin_yaml("    config:\n      ? [a]\n      : b\n"),
      step_yaml("      config:\n        nested:\n          ? [a]\n          : b\n"),
    ]
    .map(|yaml| (yaml, "[a]"));
    let other_keys = [
      (with_plugins_and_stages("~: b\n"), "~"),
      (with_plugins_and_stages("? {a: b}\n: c\n"), "{a: b}"),
    ];
    for (yaml, key) in list_keys.iter().chain(&other_keys) {
      let diagnostic = error(yaml);
      assert_eq!(diagnostic.message(), "A key in the release file must be text.", "{yaml}");
      assert_eq!(label(&diagnostic), "expected a text key");
      assert_eq!(underlined(yaml, &diagnostic), *key, "{yaml}");
    }
  }

  #[test]
  fn null_values_are_rejected_where_a_value_is_required() {
    let cases = [
      (
        with_plugins_and_stages("arguments:\n"),
        "Key 'arguments' expects a mapping, but has no value.",
      ),
      (
        with_plugins_and_stages("variables: ~\n"),
        "Key 'variables' expects a mapping, but has no value.",
      ),
      (
        format!("plugins:\n{STAGES}"),
        "Key 'plugins' expects a sequence of plugins, but has no value.",
      ),
      (
        format!("{PLUGINS}stages:\n"),
        "Key 'stages' expects a mapping of stages, but has no value.",
      ),
      (
        "plugins:\n  - name: tp\n    url:\nstages:\n  b:\n    - run: tp.go\n".to_string(),
        "Key 'url' expects a plugin URL, but has no value.",
      ),
      (
        format!("{PLUGINS}stages:\n  build:\n"),
        "Key 'build' expects a sequence of steps, but has no value.",
      ),
      (
        step_yaml("      condition:\n"),
        "Key 'condition' expects an expression, but has no value.",
      ),
      (
        step_yaml("      haltIf: ~\n"),
        "Key 'haltIf' expects an expression, but has no value.",
      ),
      (
        with_plugins_and_stages("name:\n"),
        "Key 'name' expects a name, but has no value.",
      ),
      (
        plugin_yaml("    config:\n"),
        "Key 'config' expects a mapping, but has no value.",
      ),
      (
        step_yaml("      config:\n"),
        "Key 'config' expects a mapping, but has no value.",
      ),
      (
        plugin_yaml("    permissions:\n"),
        "Key 'permissions' expects a mapping, but has no value.",
      ),
      (
        plugin_yaml("    permissions:\n      network:\n"),
        "Key 'network' expects a string or a sequence of strings, but has no value.",
      ),
      (
        plugin_yaml("    permissions:\n      filesystem:\n"),
        "Key 'filesystem' expects a filesystem access level, but has no value.",
      ),
      (
        format!("{PLUGINS}stages:\n  build:\n    - run:\n"),
        "Key 'run' expects a 'plugin.middleware' reference, but has no value.",
      ),
      (
        step_yaml("      continueOnError:\n"),
        "Key 'continueOnError' expects 'true' or 'false', but has no value.",
      ),
      (
        plugin_yaml("    permissions:\n      exec: [git, ~]\n"),
        "Key 'exec' expects a string in each item, but has no value.",
      ),
    ];
    for (yaml, message) in &cases {
      let diagnostic = error(yaml);
      assert_eq!(diagnostic.message(), *message);
      assert_eq!(label(&diagnostic), "missing value");
    }
  }

  #[test]
  fn non_scalar_string_map_values_are_rejected() {
    let yaml = with_plugins_and_stages("variables:\n  region: [eu, us]\n");
    let diagnostic = error(&yaml);
    assert_eq!(diagnostic.message(), "Key 'region' expects a string, but has a sequence.");
    assert_eq!(underlined(&yaml, &diagnostic), "[eu, us]");
    assert_eq!(label(&diagnostic), "expected a string");
  }

  #[test]
  fn plugin_must_be_a_mapping() {
    let diagnostic = error(&format!("plugins:\n  - just-a-name\n{STAGES}"));
    assert_eq!(diagnostic.message(), "Expected a mapping for a plugin.");
  }

  #[test]
  fn plugin_without_url_is_rejected() {
    let diagnostic = error(&format!("plugins:\n  - name: tp\n{STAGES}"));
    assert_eq!(diagnostic.message(), "Plugin 'tp' is missing a 'url' entry.");
    assert_eq!(label(&diagnostic), "add a 'url' entry");
  }

  #[test]
  fn unsupported_url_scheme_is_rejected() {
    let yaml = format!("plugins:\n  - name: tp\n    url: ftp://host/x.wasm\n{STAGES}");
    let diagnostic = error(&yaml);
    assert!(diagnostic.message().starts_with("Invalid plugin url: ftp://host/x.wasm."));
    assert_eq!(underlined(&yaml, &diagnostic), "ftp://host/x.wasm");
    assert_eq!(label(&diagnostic), "unsupported or malformed url");
  }

  #[test]
  fn url_without_scheme_is_rejected() {
    let diagnostic = error(&format!("plugins:\n  - name: tp\n    url: tp.wasm\n{STAGES}"));
    assert!(diagnostic.message().starts_with("Invalid plugin url: tp.wasm."));
  }

  #[test]
  fn invalid_filesystem_level_is_rejected() {
    let yaml = plugin_yaml("    permissions:\n      filesystem: everything\n");
    let diagnostic = error(&yaml);
    assert_eq!(
      diagnostic.message(),
      "Invalid filesystem access: everything. Expected one of: none, read-only, read-write."
    );
    assert_eq!(underlined(&yaml, &diagnostic), "everything");
    assert_eq!(label(&diagnostic), "unrecognized filesystem access level");
  }

  #[test]
  fn step_must_be_a_mapping() {
    let diagnostic = error(&format!("{PLUGINS}stages:\n  build:\n    - tp.go\n"));
    assert_eq!(diagnostic.message(), "Expected a mapping for a step.");
  }

  #[test]
  fn step_without_run_is_rejected() {
    let diagnostic = error(&format!("{PLUGINS}stages:\n  build:\n    - name: lonely\n"));
    assert_eq!(diagnostic.message(), "Step 'lonely' is missing a 'run' entry.");
    assert_eq!(label(&diagnostic), "add a 'run: plugin.middleware' entry");
  }

  #[test]
  fn malformed_run_references_are_rejected() {
    for run in ["tp", ".go", "tp.", "''"] {
      let yaml = format!("{PLUGINS}stages:\n  build:\n    - run: {run}\n");
      let diagnostic = error(&yaml);
      assert!(
        diagnostic
          .message()
          .ends_with("is not a valid run reference; use the format 'plugin.middleware'.")
      );
      assert_eq!(label(&diagnostic), "expected 'plugin.middleware'");
    }
  }

  #[test]
  fn non_boolean_continue_on_error_is_rejected() {
    let yaml = step_yaml("      continueOnError: maybe\n");
    let diagnostic = error(&yaml);
    assert_eq!(
      diagnostic.message(),
      "Invalid continueOnError value: maybe. Expected 'true' or 'false'."
    );
    assert_eq!(underlined(&yaml, &diagnostic), "maybe");
    assert_eq!(label(&diagnostic), "expected 'true' or 'false'");
  }

  #[test]
  fn a_step_reads_its_cpu_time_limit() {
    let limit = |raw: &str| {
      let config = parse(&step_yaml(&format!("      cpuTimeLimit: {raw}\n")));
      config.stages.value[0].steps[0].cpu_time_limit
    };
    assert_eq!(limit("20m"), Some(Duration::from_mins(20)));
    assert_eq!(limit("'1h 30m'"), Some(Duration::from_mins(90)));
    assert_eq!(limit("250ms"), Some(Duration::from_millis(250)));
    assert_eq!(parse(&step_yaml("")).stages.value[0].steps[0].cpu_time_limit, None);
  }

  #[test]
  fn a_cpu_time_limit_that_is_no_positive_duration_is_rejected() {
    for raw in ["soon", "10", "0s", "-5m", "99999999999999999999s", "9999999999999999y"] {
      let yaml = step_yaml(&format!("      cpuTimeLimit: {raw}\n"));
      let diagnostic = error(&yaml);
      assert_eq!(
        diagnostic.message(),
        format!("Invalid cpuTimeLimit value: {raw}. Expected a duration above zero, such as '90s' or '10m'.")
      );
      assert_eq!(underlined(&yaml, &diagnostic), raw);
    }
  }

  #[test]
  fn yaml_syntax_errors_point_at_the_problem() {
    let yaml = "name: [unclosed\n";
    let diagnostic = error(yaml);
    assert!(diagnostic.message().starts_with("Invalid YAML: "), "{}", diagnostic.message());
    assert_eq!(label(&diagnostic), "here");
    assert_eq!(diagnostic.span().expect("span").len(), 0);
  }

  #[test]
  fn undefined_alias_is_rejected() {
    let diagnostic = error(&with_plugins_and_stages("variables: *missing\n"));
    let message = diagnostic.message();
    assert!(
      message == "Unknown YAML alias: no matching anchor was defined." || message.starts_with("Invalid YAML: "),
      "{message}"
    );
  }

  #[test]
  fn spans_are_byte_offsets_even_after_multibyte_text() {
    let yaml = with_plugins_and_stages("name: café ☕\nnmae: x\n");
    let diagnostic = error(&yaml);
    assert_eq!(underlined(&yaml, &diagnostic), "nmae");
  }

  #[test]
  fn diagnostics_name_the_source_file() {
    let diagnostic = parse_config("- a\n", "release.yaml").expect_err("invalid");
    let source = diagnostic.source_code().expect("source code");
    let contents = source.read_span(&(0, 1).into(), 0, 0).expect("readable source");
    assert_eq!(contents.name(), Some("release.yaml"));
  }

  #[test]
  fn plugin_span_ends_at_a_last_key_without_a_value() {
    let yaml = "plugins:\n  - name: a\n    url: file://a.wasm\n    config:\n      note:\nstages:\n  s:\n    - run: a.go\n";
    let config = parse(yaml);
    let span = config.plugins.value[0].span;
    assert!(
      yaml[span.start..span.end].ends_with("note"),
      "{:?}",
      &yaml[span.start..span.end]
    );
  }

  const TOO_DEEP: &str = "YAML nesting is too deep: collections may nest at most 64 levels.";
  const TOO_MUCH_EXPANSION: &str =
    "YAML aliases expand too much: a document may expand at most 100000 nodes and 8 MiB of text through aliases.";

  /// A valid file whose first plugin's config nests `levels` collections deep, counting from the root
  /// mapping (the root, `plugins`, the plugin and its `config` take the first four).
  fn nested_plugin_config(levels: usize) -> String {
    let maps = levels - 3;
    let value = format!("{}x{}", "{a: ".repeat(maps), "}".repeat(maps));
    plugin_yaml(&format!("    config: {value}\n"))
  }

  /// `variables:` holding a scalar anchored as `l0`, then `levels` anchors that each list `width`
  /// aliases of the one before.
  fn nested_aliases(first: &str, levels: usize, width: usize) -> String {
    let lines: Vec<String> = (1..=levels)
      .map(|level| {
        let items = vec![format!("*l{}", level - 1); width].join(", ");
        format!("  l{level}: &l{level} [{items}]\n")
      })
      .collect();
    with_plugins_and_stages(&format!("variables:\n  l0: &l0 \"{first}\"\n{}", lines.concat()))
  }

  /// Levels of mappings in `value`, which is all that `nested_plugin_config` nests.
  fn config_depth(value: &ConfigValue) -> usize {
    match value {
      ConfigValue::Map(entries) => 1 + entries.values().map(|entry| config_depth(&entry.value)).max().unwrap_or(0),
      _ => 0,
    }
  }

  #[test]
  fn deep_block_nesting_is_refused() {
    let yaml = format!("{}x\n", "- ".repeat(10_000));
    let message = std::thread::Builder::new()
      .stack_size(2 << 20)
      .spawn(move || error(&yaml).message().to_string())
      .expect("spawn the parser thread")
      .join()
      .expect("the parser thread does not crash");
    assert_eq!(message, TOO_DEEP);
  }

  #[test]
  fn nesting_at_the_limit_parses() {
    let config = parse(&nested_plugin_config(MAX_DEPTH));
    let plugin_config = ConfigValue::Map(config.plugins.value[0].config.clone());
    assert_eq!(config_depth(&plugin_config), MAX_DEPTH - 3);
  }

  #[test]
  fn nesting_one_past_the_limit_is_refused() {
    let yaml = nested_plugin_config(MAX_DEPTH + 1);
    let diagnostic = error(&yaml);
    assert_eq!(diagnostic.message(), TOO_DEEP);
    // The collection is refused at its opening bracket, before anything inside it is read.
    let span = diagnostic.span().expect("span");
    assert_eq!(span.offset(), yaml.find("{a: x}").expect("innermost mapping"));
    assert_eq!(label(&diagnostic), "nested too deeply");
  }

  #[test]
  fn aliased_nesting_counts_toward_the_depth_limit() {
    let deep = format!("{}x{}", "[".repeat(40), "]".repeat(40));
    let site = format!("{}*deep{}", "[".repeat(24), "]".repeat(24));
    let yaml = with_plugins_and_stages(&format!("variables:\n  a: &deep {deep}\n  b: {site}\n"));
    let diagnostic = error(&yaml);
    assert_eq!(diagnostic.message(), TOO_DEEP);
    assert_eq!(underlined(&yaml, &diagnostic), "*deep");
  }

  #[test]
  fn nested_aliases_are_refused() {
    let yaml = nested_aliases("lol", 8, 10);
    let diagnostic = error(&yaml);
    assert_eq!(diagnostic.message(), TOO_MUCH_EXPANSION);
    assert!(underlined(&yaml, &diagnostic).starts_with("*l"));
    assert_eq!(label(&diagnostic), "alias expands past the limit");
  }

  #[test]
  fn large_aliased_scalar_is_refused() {
    let yaml = nested_aliases(&"x".repeat(100 << 10), 5, 10);
    let diagnostic = error(&yaml);
    assert_eq!(diagnostic.message(), TOO_MUCH_EXPANSION);
  }

  #[test]
  fn aliased_bytes_alone_are_refused() {
    // Two levels of ten aliases over a 100 KiB scalar copy about 10 MiB but only about 120 nodes,
    // so only the byte limit can refuse it.
    let diagnostic = error(&nested_aliases(&"x".repeat(100 << 10), 2, 10));
    assert_eq!(diagnostic.message(), TOO_MUCH_EXPANSION);
  }

  #[test]
  fn deep_nesting_stops_reading_early() {
    // The stray `]` at the end is a syntax error that only a reader that went that far would see.
    let yaml = format!("{}x\n]\n", "- ".repeat(1_000_000));
    let diagnostic = error(&yaml);
    assert_eq!(diagnostic.message(), TOO_DEEP);
    assert_eq!(diagnostic.span().expect("span").offset(), 2 * MAX_DEPTH);
  }

  #[test]
  fn deep_later_document_is_ignored() {
    // Only the first document is the release file; nesting in a later one is not checked.
    let config = parse(&format!("{PLUGINS}{STAGES}---\n{}x\n", "- ".repeat(100)));
    assert_eq!(config.plugins.value[0].name, "tp");
  }

  #[test]
  fn deep_first_document_is_refused_before_a_later_one() {
    let diagnostic = error(&format!("{}x\n---\na: b\n", "- ".repeat(100)));
    assert_eq!(diagnostic.message(), TOO_DEEP);
  }

  #[test]
  fn depth_error_wins_over_alias_budget() {
    // The aliases pass the byte limit before the nesting starts, but nesting is checked while the
    // file is read, before any alias is charged.
    let aliases = ["*s"; 9].join(", ");
    let deep = format!("{}x{}", "[".repeat(70), "]".repeat(70));
    let yaml = with_plugins_and_stages(&format!(
      "variables:\n  s: &s \"{}\"\n  t: [{aliases}]\n  u: {deep}\n",
      "x".repeat(1 << 20)
    ));
    assert_eq!(error(&yaml).message(), TOO_DEEP);
  }

  #[test]
  fn aliases_within_budget_still_parse() {
    let yaml = "plugins:\n  - name: a\n    url: file://a.wasm\n    config: &shared\n      token: abc\n      retries: '3'\n      hosts: [one, two]\n  - name: b\n    url: file://b.wasm\n    config: *shared\nstages:\n  build: &steps\n    - run: a.go\n    - run: b.go\n  again: *steps\n";
    let config = parse(yaml);
    let plugins = &config.plugins.value;
    assert_eq!(plugins[0].config.len(), 3);
    let values = |plugin: &PluginDeclaration| plugin.config.values().map(|v| v.value.clone()).collect::<Vec<_>>();
    assert_eq!(values(&plugins[0]), values(&plugins[1]));
    assert_eq!(config.stages.value[1].steps.len(), 2);
  }

  #[test]
  fn many_small_aliases_within_budget_still_parse() {
    // Four levels of ten aliases expand to about 12,000 nodes, well inside the budget: the tree builds,
    // and only the schema refuses a list where `variables` expects a string.
    let diagnostic = error(&nested_aliases("v", 4, 10));
    assert_eq!(diagnostic.message(), "Key 'l1' expects a string, but has a sequence.");
  }

  #[test]
  fn self_referencing_anchor_is_an_unknown_alias() {
    let diagnostic = error(&with_plugins_and_stages("variables: &a [*a]\n"));
    assert_eq!(diagnostic.message(), "Unknown YAML alias: no matching anchor was defined.");
  }
}

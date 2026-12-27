use crate::pipeline::config::source::ConfigSource;
use crate::pipeline::config::span::Span;
use crate::pipeline::config::tree::NodeValue;
#[cfg(feature = "runtime")]
use crate::plugin::permissions::DeclaredPermission;
#[cfg(feature = "runtime")]
use crate::sanitize::display_safe;
use miette::{Diagnostic, LabeledSpan, NamedSource, SourceCode, SourceSpan};
use std::fmt::Display;
use thiserror::Error;

#[derive(Clone, Copy)]
pub(super) enum Found {
  Nothing,
  Single,
  Sequence,
  Mapping,
}

impl From<&NodeValue> for Found {
  fn from(value: &NodeValue) -> Self {
    match value {
      NodeValue::Null => Self::Nothing,
      NodeValue::Scalar(_) => Self::Single,
      NodeValue::Seq(_) => Self::Sequence,
      NodeValue::Map(_) => Self::Mapping,
    }
  }
}

#[derive(Debug, Error)]
#[error("{message}")]
pub struct ConfigDiagnostic {
  code: &'static str,
  message: String,
  src: NamedSource<String>,
  span: Option<SourceSpan>,
  label: String,
  help: Option<String>,
}

impl Diagnostic for ConfigDiagnostic {
  fn code(&self) -> Option<Box<dyn Display + '_>> {
    Some(Box::new(self.code))
  }

  fn help(&self) -> Option<Box<dyn Display + '_>> {
    Some(Box::new(self.help.as_deref()?))
  }

  fn labels(&self) -> Option<Box<dyn Iterator<Item = LabeledSpan> + '_>> {
    Some(Box::new(
      self
        .span
        .into_iter()
        .map(|span| LabeledSpan::new_with_span(Some(self.label.clone()), span)),
    ))
  }

  fn source_code(&self) -> Option<&dyn SourceCode> {
    Some(&self.src)
  }
}

impl ConfigDiagnostic {
  #[must_use]
  pub fn invalid_syntax(source: &ConfigSource, info: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::invalid_yaml",
      source,
      format!("Invalid YAML: {info}"),
      Some(span),
      "here",
    )
  }

  #[must_use]
  pub fn unknown_alias(source: &ConfigSource, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::unknown_alias",
      source,
      "Unknown YAML alias: no matching anchor was defined.".to_string(),
      Some(span),
      "undefined alias",
    )
  }

  #[must_use]
  pub fn nesting_too_deep(source: &ConfigSource, max_depth: usize, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::nesting_too_deep",
      source,
      format!("YAML nesting is too deep: collections may nest at most {max_depth} levels."),
      Some(span),
      "nested too deeply",
    )
  }

  #[must_use]
  pub fn alias_expansion_too_large(source: &ConfigSource, max_nodes: usize, max_bytes: usize, span: Span) -> ConfigDiagnostic {
    let mib = max_bytes >> 20;
    Self::make(
      "moonlit::config::alias_expansion",
      source,
      format!(
        "YAML aliases expand too much: a document may expand at most {max_nodes} nodes and {mib} MiB of text through aliases."
      ),
      Some(span),
      "alias expands past the limit",
    )
  }

  #[must_use]
  pub fn expected_mapping(source: &ConfigSource, context: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::wrong_shape",
      source,
      format!("Expected a mapping for {context}."),
      Some(span),
      "expected a mapping",
    )
  }

  #[must_use]
  pub(super) fn wrong_shape(source: &ConfigSource, key: &str, expected: &str, found: Found, span: Span) -> ConfigDiagnostic {
    let (description, label, code) = match found {
      Found::Nothing => ("no value", "missing value".to_owned(), "moonlit::config::missing_value"),
      Found::Single => (
        "a single value",
        format!("expected {expected}"),
        "moonlit::config::wrong_shape",
      ),
      Found::Sequence => ("a sequence", format!("expected {expected}"), "moonlit::config::wrong_shape"),
      Found::Mapping => ("a mapping", format!("expected {expected}"), "moonlit::config::wrong_shape"),
    };
    Self::make(
      code,
      source,
      format!("Key '{key}' expects {expected}, but has {description}."),
      Some(span),
      label,
    )
  }

  #[must_use]
  pub(super) fn invalid_key(source: &ConfigSource, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::invalid_key",
      source,
      "A key in the release file must be text.".to_owned(),
      Some(span),
      "expected a text key",
    )
  }

  #[must_use]
  pub fn invalid_run(source: &ConfigSource, value: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::invalid_run",
      source,
      format!("'{value}' is not a valid run reference; use the format 'plugin.middleware'."),
      Some(span),
      "expected 'plugin.middleware'",
    )
  }

  #[must_use]
  pub fn missing_run(source: &ConfigSource, step: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::missing_run",
      source,
      format!("Step '{step}' is missing a 'run' entry."),
      Some(span),
      "add a 'run: plugin.middleware' entry",
    )
  }

  #[must_use]
  pub fn invalid_filesystem(source: &ConfigSource, value: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::invalid_filesystem",
      source,
      format!("Invalid filesystem access: {value}. Expected one of: none, read-only, read-write."),
      Some(span),
      "unrecognized filesystem access level",
    )
  }

  #[must_use]
  pub fn invalid_bool(source: &ConfigSource, field: &str, value: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::invalid_bool",
      source,
      format!("Invalid {field} value: {value}. Expected 'true' or 'false'."),
      Some(span),
      "expected 'true' or 'false'",
    )
  }

  #[must_use]
  pub fn invalid_duration(source: &ConfigSource, field: &str, value: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::invalid_duration",
      source,
      format!("Invalid {field} value: {value}. Expected a duration above zero, such as '90s' or '10m'."),
      Some(span),
      "expected a duration",
    )
  }

  #[must_use]
  pub fn invalid_url(source: &ConfigSource, value: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::invalid_url",
      source,
      format!(
        "Invalid plugin url: {value}. Expected an absolute URL with scheme \
                 'oci', 'file', 'http', or 'https'."
      ),
      Some(span),
      "unsupported or malformed url",
    )
  }

  #[must_use]
  pub fn missing_url(source: &ConfigSource, plugin: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::missing_url",
      source,
      format!("Plugin '{plugin}' is missing a 'url' entry."),
      Some(span),
      "add a 'url' entry",
    )
  }

  #[must_use]
  pub fn no_stages(source: &ConfigSource) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::no_stages",
      source,
      "No stages defined. A pipeline needs at least one stage.".to_string(),
      None,
      "",
    )
  }

  #[must_use]
  pub fn no_plugins(source: &ConfigSource, span: Option<Span>) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::no_plugins",
      source,
      "No plugins declared. Every step runs a middleware from a plugin, so at least one is required.".to_string(),
      span,
      "define at least one plugin",
    )
  }

  #[must_use]
  pub fn plugin_not_found(source: &ConfigSource, name: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::unknown_plugin",
      source,
      format!("No plugin is declared with the alias '{name}'."),
      Some(span),
      "unknown plugin",
    )
  }

  #[must_use]
  pub fn middleware_not_found(source: &ConfigSource, name: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::unknown_middleware",
      source,
      format!("The plugin does not export a middleware named '{name}'."),
      Some(span),
      "unknown middleware",
    )
  }

  #[must_use]
  pub fn duplicate_plugin(source: &ConfigSource, name: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::duplicate_plugin",
      source,
      format!("Duplicate plugin name '{name}'. Plugin names must be unique."),
      Some(span),
      "duplicate plugin name",
    )
  }

  #[must_use]
  pub fn unknown_key(source: &ConfigSource, key: &str, context: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::unknown_key",
      source,
      format!("Unknown {context} key '{key}'."),
      Some(span),
      "unknown key",
    )
  }

  #[must_use]
  pub fn duplicate_key(source: &ConfigSource, key: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      "moonlit::config::duplicate_key",
      source,
      format!("Duplicate key '{key}'."),
      Some(span),
      "duplicate key",
    )
  }

  #[cfg(feature = "runtime")]
  #[must_use]
  pub fn missing_grant(source: &ConfigSource, plugin: &str, missing: &DeclaredPermission, span: Span) -> ConfigDiagnostic {
    let values = if missing.values.is_empty() {
      String::new()
    } else {
      format!(" ({})", display_safe(&missing.values.join(", ")))
    };
    let mut diagnostic = Self::make(
      "moonlit::config::missing_grant",
      source,
      format!(
        "plugin '{}' needs to {}{values} \u{2014} \"{}\"",
        display_safe(plugin),
        missing.kind.verb_phrase(),
        display_safe(&missing.reason)
      ),
      Some(span),
      "this plugin is missing a permission",
    );
    diagnostic.help = Some(format!("add to its permissions: {}", missing.yaml_line()));
    diagnostic
  }

  #[must_use]
  fn make(
    code: &'static str,
    source: &ConfigSource,
    message: String,
    span: Option<Span>,
    label: impl Into<String>,
  ) -> ConfigDiagnostic {
    ConfigDiagnostic {
      code,
      message,
      src: NamedSource::new(source.name, source.yaml.to_owned()),
      span: span.map(Span::to_source_span),
      label: label.into(),
      help: None,
    }
  }

  #[must_use]
  pub fn message(&self) -> &str {
    &self.message
  }

  #[must_use]
  pub fn span(&self) -> Option<&SourceSpan> {
    self.span.as_ref()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn each_case_has_its_own_code() {
    use ConfigDiagnostic as D;

    let src = ConfigSource::new("name: demo\n", "release.yml");
    let span = Span::new(0, 4);
    let cases = [
      (D::invalid_syntax(&src, "invalid", span), "invalid_yaml"),
      (D::unknown_alias(&src, span), "unknown_alias"),
      (D::nesting_too_deep(&src, 64, span), "nesting_too_deep"),
      (D::alias_expansion_too_large(&src, 100_000, 8 << 20, span), "alias_expansion"),
      (D::expected_mapping(&src, "a plugin", span), "wrong_shape"),
      (D::wrong_shape(&src, "name", "a name", Found::Sequence, span), "wrong_shape"),
      (D::wrong_shape(&src, "name", "a name", Found::Mapping, span), "wrong_shape"),
      (
        D::wrong_shape(&src, "config", "a mapping", Found::Single, span),
        "wrong_shape",
      ),
      (D::wrong_shape(&src, "name", "a name", Found::Nothing, span), "missing_value"),
      (D::invalid_key(&src, span), "invalid_key"),
      (D::invalid_run(&src, "tp", span), "invalid_run"),
      (D::missing_run(&src, "s", span), "missing_run"),
      (D::invalid_filesystem(&src, "all", span), "invalid_filesystem"),
      (D::invalid_bool(&src, "continueOnError", "yes", span), "invalid_bool"),
      (D::invalid_duration(&src, "cpuTimeLimit", "soon", span), "invalid_duration"),
      (D::invalid_url(&src, "x", span), "invalid_url"),
      (D::missing_url(&src, "tp", span), "missing_url"),
      (D::no_stages(&src), "no_stages"),
      (D::no_plugins(&src, Some(span)), "no_plugins"),
      (D::plugin_not_found(&src, "tp", span), "unknown_plugin"),
      (D::middleware_not_found(&src, "go", span), "unknown_middleware"),
      (D::duplicate_plugin(&src, "tp", span), "duplicate_plugin"),
      (D::unknown_key(&src, "typo", "plugin", span), "unknown_key"),
      (D::duplicate_key(&src, "name", span), "duplicate_key"),
      #[cfg(feature = "runtime")]
      (
        D::missing_grant(
          &src,
          "tp",
          &declared(crate::plugin::permissions::PermissionKind::Exec, &["git"], "Tags."),
          span,
        ),
        "missing_grant",
      ),
    ];
    for (error, case) in cases {
      assert_eq!(
        error.code().expect("code").to_string(),
        format!("moonlit::config::{case}"),
        "{error}"
      );
    }
  }

  #[test]
  fn diagnostics_keep_the_source_help_and_optional_label() {
    let src = ConfigSource::new("name: demo\n", "release.yaml");
    let labeled = ConfigDiagnostic::duplicate_key(&src, "name", Span::new(0, 4));
    let unlabeled = ConfigDiagnostic::no_stages(&src);

    for error in [&labeled, &unlabeled] {
      let source = error.source_code().expect("source");
      let text = source.read_span(&(0, 4).into(), 0, 0).expect("source text");
      assert_eq!(text.name(), Some("release.yaml"));
      assert_eq!(text.data(), b"name");
    }
    let labels = labeled.labels().expect("labels").collect::<Vec<_>>();
    assert_eq!(labels, [miette::LabeledSpan::new(Some("duplicate key".to_owned()), 0, 4)]);
    assert!(labeled.help().is_none());
    assert_eq!(unlabeled.labels().expect("labels").count(), 0);
    assert!(unlabeled.help().is_none());

    #[cfg(feature = "runtime")]
    {
      let permission = declared(crate::plugin::permissions::PermissionKind::Exec, &["git"], "Tags.");
      let grant = ConfigDiagnostic::missing_grant(&src, "tp", &permission, Span::new(0, 4));
      assert_eq!(
        grant.help().expect("help").to_string(),
        "add to its permissions: exec: [\"git\"]"
      );
    }
  }

  #[test]
  fn unknown_alias_labels_the_alias_site() {
    let source = ConfigSource::new("a: *missing\n", "release.yml");
    let diagnostic = ConfigDiagnostic::unknown_alias(&source, Span::new(3, 11));
    assert_eq!(diagnostic.message(), "Unknown YAML alias: no matching anchor was defined.");
    let span = diagnostic.span().expect("span");
    assert_eq!((span.offset(), span.len()), (3, 8));
  }

  #[cfg(feature = "runtime")]
  #[test]
  fn missing_grant_escapes_plugin_text() {
    use crate::plugin::permissions::PermissionKind;
    let source = ConfigSource::new("plugins: []\n", "release.yml");
    let missing = DeclaredPermission {
      kind: PermissionKind::Exec,
      values: vec!["git\u{1b}[2K".to_string()],
      reason: "Tags.\u{1b}[1A".to_string(),
      optional: false,
    };
    let diagnostic = ConfigDiagnostic::missing_grant(&source, "tp\u{1b}[2J", &missing, Span::new(0, 7));
    assert!(!diagnostic.message().contains('\u{1b}'), "{:?}", diagnostic.message());
    assert!(
      diagnostic.message().starts_with("plugin 'tp\\x1b[2J' needs"),
      "{}",
      diagnostic.message()
    );
    assert!(diagnostic.message().contains("Tags.\\x1b[1A"), "{}", diagnostic.message());
    assert!(diagnostic.message().contains("git\\x1b[2K"), "{}", diagnostic.message());
    let help = diagnostic.help.as_deref().expect("help");
    assert!(!help.contains('\u{1b}'), "{help:?}");
  }

  #[cfg(feature = "runtime")]
  fn declared(kind: crate::plugin::permissions::PermissionKind, values: &[&str], reason: &str) -> DeclaredPermission {
    DeclaredPermission {
      kind,
      values: values.iter().map(|v| (*v).to_string()).collect(),
      reason: reason.to_string(),
      optional: false,
    }
  }

  #[cfg(feature = "runtime")]
  #[test]
  fn missing_grant_names_the_values_and_tells_what_to_add() {
    use crate::plugin::permissions::PermissionKind;
    let source = ConfigSource::new("plugins: []\n", "release.yml");
    let missing = declared(
      PermissionKind::Network,
      &["api.example.com", "*.cdn.example.com"],
      "Calls the API.",
    );
    let diagnostic = ConfigDiagnostic::missing_grant(&source, "tp", &missing, Span::new(2, 5));
    assert_eq!(
      diagnostic.message(),
      "plugin 'tp' needs to connect to the internet (api.example.com, *.cdn.example.com) \u{2014} \"Calls the API.\""
    );
    assert_eq!(
      diagnostic.help.as_deref(),
      Some("add to its permissions: network: [\"api.example.com\", \"*.cdn.example.com\"]")
    );
    assert_eq!(diagnostic.label, "this plugin is missing a permission");
    let span = diagnostic.span().expect("span");
    assert_eq!((span.offset(), span.len()), (2, 3));
  }

  #[cfg(feature = "runtime")]
  #[test]
  fn missing_grant_without_values_omits_the_value_list() {
    use crate::plugin::permissions::PermissionKind;
    let source = ConfigSource::new("plugins: []\n", "release.yml");
    let missing = declared(PermissionKind::FilesystemWrite, &[], "Writes the changelog.");
    let diagnostic = ConfigDiagnostic::missing_grant(&source, "tp", &missing, Span::new(0, 7));
    assert_eq!(
      diagnostic.message(),
      "plugin 'tp' needs to read and change files in your project \u{2014} \"Writes the changelog.\""
    );
    assert_eq!(
      diagnostic.help.as_deref(),
      Some("add to its permissions: filesystem: read-write")
    );
    assert!(diagnostic.span().is_some());
  }
}

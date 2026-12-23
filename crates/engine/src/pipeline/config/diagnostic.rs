use crate::pipeline::config::source::ConfigSource;
use crate::pipeline::config::span::Span;
use crate::pipeline::config::tree::NodeValue;
#[cfg(feature = "runtime")]
use crate::plugin::permissions::DeclaredPermission;
#[cfg(feature = "runtime")]
use crate::sanitize::display_safe;
use miette::{Diagnostic, NamedSource, SourceSpan};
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

#[derive(Debug, Error, Diagnostic)]
#[error("{message}")]
#[diagnostic(code(moonlit::config))]
pub struct ConfigDiagnostic {
  message: String,
  #[source_code]
  src: NamedSource<String>,
  #[label("{label}")]
  span: Option<SourceSpan>,
  label: String,
  #[help]
  help: Option<String>,
}

impl ConfigDiagnostic {
  #[must_use]
  pub fn invalid_syntax(source: &ConfigSource, info: &str, span: Span) -> ConfigDiagnostic {
    Self::make(source.name, source.yaml, format!("Invalid YAML: {info}"), Some(span), "here")
  }

  #[must_use]
  pub fn unknown_alias(source: &ConfigSource, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      "Unknown YAML alias: no matching anchor was defined.".to_string(),
      Some(span),
      "undefined alias",
    )
  }

  #[must_use]
  pub fn nesting_too_deep(source: &ConfigSource, max_depth: usize, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      format!("YAML nesting is too deep: collections may nest at most {max_depth} levels."),
      Some(span),
      "nested too deeply",
    )
  }

  #[must_use]
  pub fn alias_expansion_too_large(source: &ConfigSource, max_nodes: usize, max_bytes: usize, span: Span) -> ConfigDiagnostic {
    let mib = max_bytes >> 20;
    Self::make(
      source.name,
      source.yaml,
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
      source.name,
      source.yaml,
      format!("Expected a mapping for {context}."),
      Some(span),
      "expected a mapping",
    )
  }

  #[must_use]
  pub(super) fn wrong_shape(source: &ConfigSource, key: &str, expected: &str, found: Found, span: Span) -> ConfigDiagnostic {
    let (description, label) = match found {
      Found::Nothing => ("no value", "missing value".to_owned()),
      Found::Single => ("a single value", format!("expected {expected}")),
      Found::Sequence => ("a sequence", format!("expected {expected}")),
      Found::Mapping => ("a mapping", format!("expected {expected}")),
    };
    Self::make(
      source.name,
      source.yaml,
      format!("Key '{key}' expects {expected}, but has {description}."),
      Some(span),
      &label,
    )
  }

  #[must_use]
  pub(super) fn invalid_key(source: &ConfigSource, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      "A key in the release file must be text.".to_owned(),
      Some(span),
      "expected a text key",
    )
  }

  #[must_use]
  pub fn invalid_run(source: &ConfigSource, value: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      format!("'{value}' is not a valid run reference; use the format 'plugin.middleware'."),
      Some(span),
      "expected 'plugin.middleware'",
    )
  }

  #[must_use]
  pub fn missing_run(source: &ConfigSource, step: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      format!("Step '{step}' is missing a 'run' entry."),
      Some(span),
      "add a 'run: plugin.middleware' entry",
    )
  }

  #[must_use]
  pub fn invalid_filesystem(source: &ConfigSource, value: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      format!("Invalid filesystem access: {value}. Expected one of: none, read-only, read-write."),
      Some(span),
      "unrecognized filesystem access level",
    )
  }

  #[must_use]
  pub fn invalid_bool(source: &ConfigSource, field: &str, value: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      format!("Invalid {field} value: {value}. Expected 'true' or 'false'."),
      Some(span),
      "expected 'true' or 'false'",
    )
  }

  #[must_use]
  pub fn invalid_url(source: &ConfigSource, value: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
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
      source.name,
      source.yaml,
      format!("Plugin '{plugin}' is missing a 'url' entry."),
      Some(span),
      "add a 'url' entry",
    )
  }

  #[must_use]
  pub fn no_stages(source: &ConfigSource) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      "No stages defined. A pipeline needs at least one stage.".to_string(),
      None,
      "",
    )
  }

  #[must_use]
  pub fn no_plugins(source: &ConfigSource, span: Option<Span>) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      "No plugins declared. Every step runs a middleware from a plugin, so at least one is required.".to_string(),
      span,
      "define at least one plugin",
    )
  }

  #[must_use]
  pub fn plugin_not_found(source: &ConfigSource, name: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      format!("No plugin is declared with the alias '{name}'."),
      Some(span),
      "unknown plugin",
    )
  }

  #[must_use]
  pub fn middleware_not_found(source: &ConfigSource, name: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      format!("The plugin does not export a middleware named '{name}'."),
      Some(span),
      "unknown middleware",
    )
  }

  #[must_use]
  pub fn duplicate_plugin(source: &ConfigSource, name: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      format!("Duplicate plugin name '{name}'. Plugin names must be unique."),
      Some(span),
      "duplicate plugin name",
    )
  }

  #[must_use]
  pub fn unknown_key(source: &ConfigSource, key: &str, context: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
      format!("Unknown {context} key '{key}'."),
      Some(span),
      "unknown key",
    )
  }

  #[must_use]
  pub fn duplicate_key(source: &ConfigSource, key: &str, span: Span) -> ConfigDiagnostic {
    Self::make(
      source.name,
      source.yaml,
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
      source.name,
      source.yaml,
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
  fn make(config_name: &str, config_content: &str, message: String, span: Option<Span>, label: &str) -> ConfigDiagnostic {
    ConfigDiagnostic {
      message,
      src: NamedSource::new(config_name, config_content.to_string()),
      span: span.map(Span::to_source_span),
      label: label.to_owned(),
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

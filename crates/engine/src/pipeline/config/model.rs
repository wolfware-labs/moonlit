use crate::pipeline::config::span::{Span, Spanned};
use indexmap::IndexMap;
use std::time::Duration;

pub type ConfigMap = IndexMap<String, Spanned<ConfigValue>>;

#[derive(Clone, Debug, PartialEq)]
pub enum ConfigValue {
  Null,
  String(String),
  List(Vec<Spanned<ConfigValue>>),
  Map(ConfigMap),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PipelineConfig {
  pub name: String,
  pub arguments: IndexMap<String, String>,
  pub variables: IndexMap<String, String>,
  pub plugins: Spanned<Vec<PluginDeclaration>>,
  pub stages: Spanned<Vec<Stage>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stage {
  pub name: String,
  pub steps: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PluginDeclaration {
  pub name: String,
  pub url: Spanned<PluginUrl>,
  pub config: ConfigMap,
  pub permissions: Option<Permissions>,
  pub span: Span,
  pub permissions_span: Option<Span>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PluginUrl {
  Oci(String),
  File(String),
  Http(String),
  Https(String),
}

impl PluginUrl {
  #[must_use]
  pub fn as_str(&self) -> &str {
    match self {
      PluginUrl::Oci(s) | PluginUrl::File(s) | PluginUrl::Http(s) | PluginUrl::Https(s) => s,
    }
  }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
  pub name: String,
  pub run: Spanned<Run>,
  pub condition: Option<String>,
  pub halt_if: Option<String>,
  pub continue_on_error: bool,
  /// How long the step's plugin may compute; the engine's limit when `None`.
  pub cpu_time_limit: Option<Duration>,
  pub config: ConfigMap,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
  pub plugin: String,
  pub middleware: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Permissions {
  pub network: Vec<String>,
  pub exec: Vec<String>,
  pub env: Vec<String>,
  pub filesystem: FilesystemAccess,
}

impl Permissions {
  #[must_use]
  pub fn full_trust() -> Self {
    Self {
      network: vec!["*".to_string()],
      exec: vec!["*".to_string()],
      env: vec!["*".to_string()],
      filesystem: FilesystemAccess::ReadWrite,
    }
  }

  #[must_use]
  pub fn deny() -> Self {
    Self {
      network: vec![],
      exec: vec![],
      env: vec![],
      filesystem: FilesystemAccess::None,
    }
  }
}

/// How much of the project a plugin may touch, ordered from least to most access.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FilesystemAccess {
  None,
  ReadOnly,
  ReadWrite,
}

impl FilesystemAccess {
  /// The value as written after `filesystem:` in a release file.
  #[must_use]
  pub fn as_str(self) -> &'static str {
    match self {
      FilesystemAccess::None => "none",
      FilesystemAccess::ReadOnly => "read-only",
      FilesystemAccess::ReadWrite => "read-write",
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn permissions_full_trust_defaults() {
    let p = Permissions::full_trust();
    assert_eq!(p.network, vec!["*".to_string()]);
    assert_eq!(p.exec, vec!["*".to_string()]);
    assert_eq!(p.env, vec!["*".to_string()]);
    assert_eq!(p.filesystem, FilesystemAccess::ReadWrite);
  }

  #[test]
  fn permissions_deny_grants_nothing() {
    let p = Permissions::deny();
    assert!(p.network.is_empty());
    assert!(p.exec.is_empty());
    assert!(p.env.is_empty());
    assert_eq!(p.filesystem, FilesystemAccess::None);
  }

  #[test]
  fn filesystem_access_is_written_as_in_the_release_file() {
    assert_eq!(FilesystemAccess::None.as_str(), "none");
    assert_eq!(FilesystemAccess::ReadOnly.as_str(), "read-only");
    assert_eq!(FilesystemAccess::ReadWrite.as_str(), "read-write");
  }
}

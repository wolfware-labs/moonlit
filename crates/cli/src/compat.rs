use moonlit_engine::pipeline::IncompatiblePlugin;
use moonlit_engine::plugin::world::{WorldMismatch, is_newer, supports};
use moonlit_engine::registry::{RegistryClient, RegistryError, VerificationStatus, VersionRule};
use semver::Version;

use crate::display::display_safe;
use crate::plugin_spec::{RegistryRef, registry_ref};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Suggestion {
  Version {
    version: String,
    major: bool,
    status: VerificationStatus,
  },
  NoneCompatible,
  NotFromRegistry,
  RegistryUnavailable,
  NoRegistryClient {
    text: String,
  },
  RegistryDenied {
    host: String,
    status: u16,
  },
  RegistryError {
    text: String,
  },
}

/// Looks up, for each incompatible plugin, what the user can do about it; registry lookups happen only for `oci://` URLs.
pub async fn suggestions(list: &[IncompatiblePlugin], offline: bool) -> Vec<(IncompatiblePlugin, Suggestion)> {
  let mut answers: Vec<Option<Suggestion>> = vec![None; list.len()];
  let mut by_host: Vec<(String, Vec<(usize, RegistryRef)>)> = Vec::new();
  for (index, plugin) in list.iter().enumerate() {
    let Some(reference) = registry_ref(&plugin.url) else {
      answers[index] = Some(Suggestion::NotFromRegistry);
      continue;
    };
    if offline {
      answers[index] = Some(Suggestion::RegistryUnavailable);
      continue;
    }
    match by_host.iter_mut().find(|(host, _)| *host == reference.host) {
      Some((_, group)) => group.push((index, reference)),
      None => by_host.push((reference.host.clone(), vec![(index, reference)])),
    }
  }

  let mut hosts = tokio::task::JoinSet::new();
  for (host, group) in by_host {
    hosts.spawn(async move {
      let client = match RegistryClient::for_host(&host) {
        Ok(client) => client,
        Err(error) => {
          let suggestion = match error {
            RegistryError::Unreachable(text) => Suggestion::NoRegistryClient { text },
            other => failed(&other, &host),
          };
          return group.into_iter().map(|(index, _)| (index, suggestion.clone())).collect();
        }
      };
      let mut out = Vec::with_capacity(group.len());
      let mut unreachable = false;
      for (index, reference) in group {
        if unreachable {
          out.push((index, Suggestion::RegistryUnavailable));
          continue;
        }
        let suggestion = match lookup_suggestion(&client, &reference).await {
          Ok(suggestion) => suggestion,
          Err(error) => {
            unreachable = matches!(error, RegistryError::Unreachable(_));
            failed(&error, &reference.host)
          }
        };
        out.push((index, suggestion));
      }
      out
    });
  }
  while let Some(joined) = hosts.join_next().await {
    let group = joined.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
    for (index, suggestion) in group {
      answers[index] = Some(suggestion);
    }
  }

  list
    .iter()
    .zip(answers)
    .map(|(plugin, suggestion)| (plugin.clone(), suggestion.unwrap_or(Suggestion::RegistryUnavailable)))
    .collect()
}

async fn lookup_suggestion(client: &RegistryClient, reference: &RegistryRef) -> Result<Suggestion, RegistryError> {
  let lookup = |current: Option<Version>, cross_major: bool| {
    let rule = VersionRule {
      current,
      cross_major,
      pre: false,
    };
    let client = client.clone();
    let (org, name) = (reference.org.clone(), reference.name.clone());
    async move { client.newest_compatible(&org, &name, supports, rule).await }
  };
  if let Ok(current) = Version::parse(&reference.tag)
    && let Some(detail) = lookup(Some(current), false).await?
  {
    return Ok(Suggestion::Version {
      version: detail.version,
      major: false,
      status: detail.status,
    });
  }
  Ok(match lookup(None, true).await? {
    Some(detail) => Suggestion::Version {
      version: detail.version,
      major: true,
      status: detail.status,
    },
    None => Suggestion::NoneCompatible,
  })
}

fn failed(error: &RegistryError, host: &str) -> Suggestion {
  match error {
    RegistryError::NotARegistry(_) => Suggestion::NotFromRegistry,
    RegistryError::Denied { status, .. } => Suggestion::RegistryDenied {
      host: host.to_string(),
      status: *status,
    },
    RegistryError::Unreachable(_) => Suggestion::RegistryUnavailable,
    other => Suggestion::RegistryError { text: other.to_string() },
  }
}

/// Renders one block per plugin: what it was built for, and what to do about it.
#[must_use]
pub fn render(entries: &[(IncompatiblePlugin, Suggestion)]) -> String {
  entries.iter().map(|(plugin, suggestion)| block(plugin, suggestion)).collect()
}

fn block(plugin: &IncompatiblePlugin, suggestion: &Suggestion) -> String {
  let mismatch = WorldMismatch {
    found: plugin.plugin_world.clone(),
  };
  let mut lines = vec![format!("✗ {}  {}", plugin.name, plugin.url), format!("  {mismatch}")];
  if let Some(hint) = hint(suggestion, plugin) {
    lines.push(format!("  {hint}"));
  }
  lines.iter().map(|line| display_safe(line)).collect::<Vec<_>>().join("\n") + "\n"
}

/// Additional advice for an incompatible plugin. Returns `None` when the mismatch already explains what to do
/// or the registry was unavailable.
#[must_use]
pub fn hint(suggestion: &Suggestion, plugin: &IncompatiblePlugin) -> Option<String> {
  let engine = &plugin.engine_world;
  match suggestion {
    Suggestion::Version { version, major, .. } => {
      let flag = if *major { " --major" } else { "" };
      Some(format!("use {version} instead (run `moonlit doctor{flag}` to fix)"))
    }
    Suggestion::NoneCompatible => Some(format!("no version of this plugin supports {engine} yet")),
    Suggestion::NotFromRegistry if plugin.plugin_world.as_deref().is_some_and(is_newer) => None,
    Suggestion::NotFromRegistry => Some(format!("rebuild it against moonlit-pdk for {engine}")),
    Suggestion::RegistryDenied { host, status } => Some(format!(
      "registry at {host} answered {status} on /graphql, no version to suggest"
    )),
    Suggestion::RegistryError { text } => Some(format!("the registry answered with an error: {text}")),
    Suggestion::NoRegistryClient { text } => Some(format!("no version to suggest: {text}")),
    Suggestion::RegistryUnavailable => None,
  }
}

#[cfg(test)]
mod tests {
  use wiremock::matchers::{method, path};
  use wiremock::{Mock, MockServer, Request, ResponseTemplate};

  use super::*;

  fn plugin(world: Option<&str>) -> IncompatiblePlugin {
    IncompatiblePlugin {
      name: "p".to_string(),
      url: "file:///p.wasm".to_string(),
      plugin_world: world.map(str::to_string),
      engine_world: "moonlit:plugin@0.4.0".to_string(),
    }
  }

  fn on_registry(host: &str, name: &str) -> IncompatiblePlugin {
    IncompatiblePlugin {
      name: name.to_string(),
      url: format!("oci://{host}/acme/{name}:1.0.0"),
      ..plugin(Some("moonlit:plugin@0.3.0"))
    }
  }

  fn assert_http_500(suggestion: &Suggestion) {
    let line = hint(suggestion, &plugin(Some("moonlit:plugin@0.3.0"))).unwrap_or_default();
    assert!(line.starts_with("the registry answered with an error: "), "{suggestion:?}");
    assert!(line.contains("500"), "{line}");
  }

  #[test]
  fn newer_plugin_world_asks_for_a_cli_upgrade() {
    let text = render(&[(plugin(Some("moonlit:plugin@0.5.0")), Suggestion::RegistryUnavailable)]);
    assert!(
      text.contains("this CLI supports moonlit:plugin@0.4.0 — upgrade the CLI\n"),
      "{text}"
    );
    let patch = render(&[(plugin(Some("moonlit:plugin@0.4.1")), Suggestion::RegistryUnavailable)]);
    assert!(patch.contains("upgrade the CLI"), "{patch}");
    let older = render(&[(plugin(Some("moonlit:plugin@0.3.0")), Suggestion::RegistryUnavailable)]);
    assert!(!older.contains("upgrade the CLI"), "{older}");
    let same = render(&[(plugin(Some("moonlit:plugin@0.4.0")), Suggestion::RegistryUnavailable)]);
    assert!(!same.contains("upgrade the CLI"), "{same}");
  }

  #[test]
  fn file_plugin_on_a_newer_contract_needs_only_a_cli_upgrade() {
    let text = render(&[(plugin(Some("moonlit:plugin@0.4.1")), Suggestion::NotFromRegistry)]);
    assert!(text.contains("upgrade the CLI"), "{text}");
    assert!(!text.contains("rebuild"), "{text}");
    assert_eq!(text.lines().count(), 2, "{text}");
  }

  #[test]
  fn version_suggestion_names_the_doctor_command_that_applies_it() {
    let line = |major| {
      render(&[(
        plugin(Some("moonlit:plugin@0.3.0")),
        Suggestion::Version {
          version: "2.0.0".to_string(),
          major,
          status: VerificationStatus::Verified,
        },
      )])
    };
    assert!(line(false).contains("use 2.0.0 instead (run `moonlit doctor` to fix)\n"));
    assert!(line(true).contains("use 2.0.0 instead (run `moonlit doctor --major` to fix)\n"));
  }

  #[test]
  fn each_suggestion_has_its_line() {
    let entry = |s| render(&[(plugin(Some("moonlit:plugin@0.3.0")), s)]);
    assert!(entry(Suggestion::NoneCompatible).contains("no version of this plugin supports moonlit:plugin@0.4.0 yet"));
    assert!(entry(Suggestion::NotFromRegistry).contains("rebuild it against moonlit-pdk for moonlit:plugin@0.4.0"));
    assert_eq!(entry(Suggestion::RegistryUnavailable).lines().count(), 2);
    let no_client = entry(Suggestion::NoRegistryClient {
      text: "no authorities\ncheck certificates".to_string(),
    });
    assert!(
      no_client.contains("  no version to suggest: no authorities\\x0acheck certificates\n"),
      "{no_client}"
    );
    let denied = entry(Suggestion::RegistryDenied {
      host: "public.ecr.aws".to_string(),
      status: 401,
    });
    assert!(
      denied.contains("registry at public.ecr.aws answered 401 on /graphql, no version to suggest\n"),
      "{denied}"
    );
    let answered = entry(Suggestion::RegistryError {
      text: "registry returned an error: boom".to_string(),
    });
    assert!(
      answered.contains("  the registry answered with an error: registry returned an error: boom\n"),
      "{answered}"
    );
  }

  #[tokio::test]
  async fn plugins_on_an_unreachable_registry_are_not_asked_about_after_the_first() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/graphql"))
      .respond_with_err(|_: &Request| std::io::Error::from(std::io::ErrorKind::ConnectionReset))
      .expect(1)
      .mount(&server)
      .await;
    let host = server.address().to_string();
    let list: Vec<IncompatiblePlugin> = ["a", "b", "c"].iter().map(|name| on_registry(&host, name)).collect();

    let entries = suggestions(&list, false).await;

    assert!(
      entries.iter().all(|(_, s)| *s == Suggestion::RegistryUnavailable),
      "{entries:?}"
    );
    assert_eq!(
      entries.iter().map(|(p, _)| p.name.as_str()).collect::<Vec<_>>(),
      ["a", "b", "c"]
    );
  }

  #[tokio::test]
  async fn a_server_error_does_not_stop_the_other_plugins_on_the_host_from_being_asked() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .and(path("/graphql"))
      .respond_with(ResponseTemplate::new(500))
      .expect(3)
      .mount(&server)
      .await;
    let host = server.address().to_string();
    let list: Vec<IncompatiblePlugin> = ["a", "b", "c"].iter().map(|name| on_registry(&host, name)).collect();

    let entries = suggestions(&list, false).await;

    assert_eq!(entries.len(), 3);
    for (_, suggestion) in &entries {
      assert_http_500(suggestion);
    }
  }

  #[tokio::test]
  async fn each_plugin_is_asked_at_its_own_registry() {
    let mut servers = Vec::new();
    for name in ["first registry", "second registry"] {
      let server = MockServer::start().await;
      Mock::given(method("POST"))
        .and(path("/graphql"))
        .respond_with(ResponseTemplate::new(500))
        .named(name)
        .expect(1)
        .mount(&server)
        .await;
      servers.push(server);
    }
    let list: Vec<IncompatiblePlugin> = servers
      .iter()
      .map(|server| on_registry(&server.address().to_string(), "p"))
      .collect();

    let entries = suggestions(&list, false).await;

    assert_eq!(entries.len(), 2);
    for (_, suggestion) in &entries {
      assert_http_500(suggestion);
    }
  }

  #[test]
  fn an_unknown_plugin_world_does_not_ask_for_a_cli_upgrade() {
    let text = render(&[(plugin(None), Suggestion::RegistryUnavailable)]);
    assert!(!text.contains("upgrade the CLI"), "{text}");
  }

  #[tokio::test]
  async fn offline_lookups_are_unavailable_and_bad_hosts_are_errors() {
    let offline = suggestions(&[on_registry("registry.moonlit.rs", "p")], true).await;
    assert_eq!(offline[0].1, Suggestion::RegistryUnavailable);
    let bad_port = suggestions(&[on_registry("localhost:99999", "p")], false).await;
    assert!(
      matches!(&bad_port[0].1, Suggestion::RegistryError { text } if text.contains("localhost:99999")),
      "{:?}",
      bad_port[0].1
    );
  }

  #[tokio::test]
  async fn a_package_without_versions_has_none_compatible() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
      .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "data": { "package": { "versions": [] } } })))
      .mount(&server)
      .await;
    let list = [on_registry(&server.address().to_string(), "p")];

    let entries = suggestions(&list, false).await;

    assert_eq!(entries[0].1, Suggestion::NoneCompatible);
  }
}

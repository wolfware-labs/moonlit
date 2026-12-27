use moonlit_engine::plugin::permissions::{DeclaredPermission, grants_for};
use moonlit_engine::plugin::publish::PLUGIN_WORLD;
use moonlit_engine::plugin::world::{WorldMismatch, supports};
use moonlit_engine::registry::{RegistryClient, VerificationStatus, VersionDetail, VersionRule};
use moonlit_engine::scheme::strip_scheme;

use crate::cli::{AddArgs, DEFAULT_REGISTRY_HOST, OutputMode};
use crate::commands::common::{display_path, fail, prompt_failed, read_release, write_release};
use crate::consent::{self, Answer, ConsentView};
use crate::display::display_safe;
use crate::plugin_probe::probe;
use crate::plugin_spec::{PluginSpec, RegistryRef, registry_ref};
use crate::release_file::{PluginEntry, ReleaseFileError, add_plugin, check_addable};
use crate::render::resolve_mode;

const NO_TERMINAL: &str = "refusing to add a plugin without a terminal to confirm; pass --yes";

struct Target {
  url: String,
  label: Option<String>,
  version: Option<String>,
  status: Option<VerificationStatus>,
}

#[must_use]
pub async fn run(output: Option<OutputMode>, args: AddArgs) -> i32 {
  match add(output, &args).await {
    Ok(code) | Err(code) => code,
  }
}

async fn add(output: Option<OutputMode>, args: &AddArgs) -> Result<i32, i32> {
  if !args.yes && !consent::interactive() {
    return fail(NO_TERMINAL, 2);
  }
  let spec = PluginSpec::parse(&args.plugin).or_else(|e| fail(&e, 2))?;
  let (path, before) = read_release(args.file_path.as_deref())?;
  let target = resolve_target(spec, args.registry.as_deref()).await?;
  let probe = probe(&target.url).await.or_else(|e| fail(&e.to_string(), 3))?;

  let meta = &probe.meta;
  let name = args.name.clone().unwrap_or_else(|| {
    meta
      .name
      .rsplit_once('/')
      .map_or(meta.name.as_str(), |(_, last)| last)
      .to_string()
  });
  check_addable(&before, &name, &target.url).or_else(|e| fail(&clash_message(&e, &target.url), 2))?;
  let (optional, required): (Vec<&DeclaredPermission>, Vec<&DeclaredPermission>) =
    meta.permissions.iter().partition(|p| p.optional);
  let view = ConsentView {
    plugin: target.label.as_deref().unwrap_or(&meta.name),
    version: target.version.as_deref().unwrap_or(&meta.version),
    status: target.status,
    description: &meta.description,
    required,
    optional,
    not_requested: true,
  };
  consent::show(&consent::render(&view, resolve_mode(output) == OutputMode::Pretty), !args.yes);

  let accepted = accepted_optional(&view.optional, args)?;
  let entry = PluginEntry {
    name: name.clone(),
    url: target.url.clone(),
    permissions: grants_for(&meta.permissions, &|p| accepted.contains(&p)),
  };
  let after = add_plugin(&before, &entry).or_else(|e| fail(&clash_message(&e, &target.url), 2))?;
  let file = display_path(args.file_path.as_deref(), &path);
  consent::show(&consent::render_changes(&file, &before, &after), !args.yes);

  if !args.yes && consent::ask("Allow and add?").or_else(|e| prompt_failed(&e))? == Answer::No {
    println!("Nothing changed.");
    return Ok(1);
  }
  write_release(&path, &after)?;
  println!("Added {} to {file}.", display_safe(&name));
  Ok(0)
}

async fn resolve_target(spec: PluginSpec, registry: Option<&str>) -> Result<Target, i32> {
  match spec {
    PluginSpec::Url(url) => Ok(Target {
      url,
      label: None,
      version: None,
      status: None,
    }),
    PluginSpec::Registry { org, name, version } => {
      let registry = registry.unwrap_or(DEFAULT_REGISTRY_HOST);
      let client = RegistryClient::for_host(registry).or_else(|e| fail(&e.to_string(), 2))?;
      let detail = registry_version(&client, &org, &name, version.as_deref())
        .await
        .or_else(|message| fail(&message, 3))?;
      let reference = RegistryRef {
        host: oci_host(registry).to_string(),
        org: org.clone(),
        name: name.clone(),
        tag: detail.version.clone(),
      };
      Ok(Target {
        url: reference.with_tag(&detail.version),
        label: Some(format!("{org}/{name}")),
        version: Some(detail.version),
        status: Some(detail.status),
      })
    }
  }
}

fn clash_message(e: &ReleaseFileError, url: &str) -> String {
  match e {
    ReleaseFileError::NameTaken { name, url: declared } if same_plugin(declared, url) => {
      format!("{e}; run `moonlit update {name}` to change its version")
    }
    ReleaseFileError::NameTaken { .. } => format!("{e}; pass --name to add it under another name"),
    ReleaseFileError::UrlPresent { name } => format!("{e}; run `moonlit update {name}` to change its version"),
    e => e.to_string(),
  }
}

fn same_plugin(declared: &str, url: &str) -> bool {
  match (registry_ref(declared), registry_ref(url)) {
    (Some(a), Some(b)) => a.host.eq_ignore_ascii_case(&b.host) && a.org == b.org && a.name == b.name,
    _ => declared == url,
  }
}

fn accepted_optional<'a>(optional: &[&'a DeclaredPermission], args: &AddArgs) -> Result<Vec<&'a DeclaredPermission>, i32> {
  if args.with_optional {
    return Ok(optional.to_vec());
  }
  if args.yes {
    return Ok(Vec::new());
  }
  let mut accepted = Vec::new();
  for p in optional {
    if consent::ask_optional(p).or_else(|e| prompt_failed(&e))? == Answer::Yes {
      accepted.push(*p);
    }
  }
  Ok(accepted)
}

async fn registry_version(
  client: &RegistryClient,
  org: &str,
  name: &str,
  version: Option<&str>,
) -> Result<VersionDetail, String> {
  let Some(version) = version else {
    return client
      .newest_compatible(org, name, supports, VersionRule::default())
      .await
      .map_err(|e| e.to_string())?
      .ok_or_else(|| format!("no version of {org}/{name} in the registry supports {PLUGIN_WORLD}"));
  };
  let detail = client
    .package_version(org, name, version)
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| format!("{org}/{name}@{version} is not in the registry"))?;
  if detail.world_version.as_deref().is_some_and(supports) {
    return Ok(detail);
  }
  let mismatch = WorldMismatch {
    found: detail.world_version,
  };
  Err(format!("{org}/{name}@{version}: {mismatch}"))
}

fn oci_host(registry: &str) -> &str {
  let rest = strip_scheme(registry, "https://")
    .or_else(|| strip_scheme(registry, "http://"))
    .unwrap_or(registry);
  rest.split('/').next().unwrap_or(rest)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn oci_host_drops_scheme_and_path() {
    assert_eq!(oci_host("registry.moonlit.rs"), "registry.moonlit.rs");
    assert_eq!(oci_host("https://registry.moonlit.rs/graphql"), "registry.moonlit.rs");
    assert_eq!(oci_host("http://127.0.0.1:5185"), "127.0.0.1:5185");
    assert_eq!(oci_host("HTTPS://registry.moonlit.rs/graphql"), "registry.moonlit.rs");
    assert_eq!(oci_host("Http://127.0.0.1:5185"), "127.0.0.1:5185");
  }

  #[test]
  fn same_plugin_needs_the_same_host_org_and_name() {
    assert!(same_plugin("oci://h/o/n:1.0.0", "oci://h/o/n:2.0.0"));
    assert!(!same_plugin("oci://h/o/n:1.0.0", "oci://g/o/n:1.0.0"));
    assert!(!same_plugin("oci://h/o/n:1.0.0", "oci://h/p/n:1.0.0"));
    assert!(!same_plugin("oci://h/o/n:1.0.0", "oci://h/o/m:1.0.0"));
  }

  #[test]
  fn same_plugin_ignores_the_case_of_the_host_only() {
    assert!(same_plugin(
      "oci://registry.moonlit.rs/o/n:1.0.0",
      "oci://REGISTRY.Moonlit.rs/o/n:2.0.0"
    ));
    assert!(!same_plugin("oci://h/o/n:1.0.0", "oci://h/O/n:1.0.0"));
    assert!(!same_plugin("oci://h/o/n:1.0.0", "oci://h/o/N:1.0.0"));
  }

  #[test]
  fn other_clashes_keep_their_message() {
    let e = ReleaseFileError::Invalid("broken".to_string());
    assert_eq!(clash_message(&e, "file://x.wasm"), e.to_string());
  }
}

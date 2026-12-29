use crate::plugin::PluginError;
use semver::Version;
use wasmparser::{Parser, Payload};

pub const PLUGIN_WORLD: &str = "moonlit:plugin@0.4.0";

const INTERFACE_PREFIX: &str = "moonlit:plugin/";
const WORLD_PREFIX: &str = "moonlit:plugin@";

/// How a message names the contract of a component that imports none.
pub const UNKNOWN_WORLD: &str = "an unknown plugin contract";

/// A component built for a plugin contract this engine does not support; `found` is `None` when it imports none.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("built for {}, this CLI supports {PLUGIN_WORLD}{}", .found.as_deref().unwrap_or(UNKNOWN_WORLD), upgrade_hint(.found.as_deref()))]
pub struct WorldMismatch {
  pub found: Option<String>,
}

fn upgrade_hint(found: Option<&str>) -> &'static str {
  if found.is_some_and(is_newer) {
    " — upgrade the CLI"
  } else {
    ""
  }
}

/// Why a component failed the plugin contract check.
#[derive(Debug, thiserror::Error)]
pub enum WorldError {
  /// The bytes could not be read as a component.
  #[error(transparent)]
  Load(#[from] PluginError),
  /// The component targets another contract, or none.
  #[error(transparent)]
  Mismatch(#[from] WorldMismatch),
}

/// Checks that this engine supports the plugin contract a component targets, and returns that contract.
pub fn check(bytes: &[u8]) -> Result<String, WorldError> {
  match component_world(bytes, PLUGIN_WORLD)? {
    Some(world) if supports(&world) => Ok(world),
    found => Err(WorldMismatch { found }.into()),
  }
}

/// Whether this engine loads a plugin built for `world`: any patch version of the minor version of [`PLUGIN_WORLD`], up
/// to its own. `crates/pdk/wit/moonlit-plugin.wit` says what a patch version may change.
#[must_use]
pub fn supports(world: &str) -> bool {
  in_range(world, PLUGIN_WORLD)
}

/// Whether `world` names a newer contract than [`PLUGIN_WORLD`].
#[must_use]
pub fn is_newer(world: &str) -> bool {
  match (contract_version(world), contract_version(PLUGIN_WORLD)) {
    (Some(plugin), Some(engine)) => plugin > engine,
    _ => false,
  }
}

/// The version in a contract name such as `moonlit:plugin@0.4.0`.
#[must_use]
pub fn contract_version(world: &str) -> Option<Version> {
  Version::parse(world.strip_prefix(WORLD_PREFIX)?).ok()
}

fn in_range(world: &str, newest: &str) -> bool {
  let (Some(built_for), Some(newest)) = (contract_version(world), contract_version(newest)) else {
    return false;
  };
  built_for.pre.is_empty()
    && built_for.build.is_empty()
    && (built_for.major, built_for.minor) == (newest.major, newest.minor)
    && built_for.patch <= newest.patch
}

/// Reads the plugin contract a component targets from its import names, as `moonlit:plugin@<version>`.
/// When the imports name several versions, returns the first one an engine at `newest` does not support, else the
/// highest. Returns `None` when the component imports nothing from the `moonlit:plugin` package.
fn component_world(bytes: &[u8], newest: &str) -> Result<Option<String>, PluginError> {
  let mut found: Option<String> = None;
  for payload in Parser::new(0).parse_all(bytes) {
    let payload = payload.map_err(|e| PluginError::Load(e.to_string()))?;
    if let Payload::ComponentImportSection(reader) = payload {
      for import in reader {
        let import = import.map_err(|e| PluginError::Load(e.to_string()))?;
        if let Some(version) = interface_version(import.name.name) {
          let world = format!("{WORLD_PREFIX}{version}");
          if !in_range(&world, newest) {
            return Ok(Some(world));
          }
          if found.as_deref().and_then(contract_version) < contract_version(&world) {
            found = Some(world);
          }
        }
      }
    }
  }
  Ok(found)
}

fn interface_version(import_name: &str) -> Option<&str> {
  let rest = import_name.strip_prefix(INTERFACE_PREFIX)?;
  let (_, version) = rest.split_once('@')?;
  Some(version)
}

#[cfg(test)]
pub(crate) mod tests {
  use super::*;
  use crate::engine::Engine;
  use std::path::Path;

  fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)).unwrap()
  }

  pub(crate) fn component_importing(versions: &[&str]) -> Vec<u8> {
    let imports: Vec<String> = versions
      .iter()
      .enumerate()
      .map(|(i, version)| format!(r#"(import "moonlit:plugin/i{i}@{version}" (instance))"#))
      .collect();
    wat::parse_str(format!("(component {})", imports.concat())).unwrap()
  }

  #[test]
  fn supports_patch_versions_up_to_its_own() {
    for world in ["moonlit:plugin@0.4.0", "moonlit:plugin@0.4.1", "moonlit:plugin@0.4.2"] {
      assert!(in_range(world, "moonlit:plugin@0.4.2"), "{world}");
    }
  }

  #[test]
  fn refuses_every_other_contract() {
    for world in [
      "moonlit:plugin@0.4.3",
      "moonlit:plugin@0.3.0",
      "moonlit:plugin@0.3.2",
      "moonlit:plugin@0.5.0",
      "moonlit:plugin@1.4.0",
      "moonlit:plugin@0.4.1-rc.1",
      "moonlit:plugin@0.4.1+build",
      "moonlit:plugin@0.4",
      "moonlit:plugin@^0.4.0",
      "moonlit:plugin@ 0.4.0",
      "moonlit:plugin@00.4.0",
      "moonlit:plugin@",
      "moonlit:plugin",
      "MOONLIT:plugin@0.4.0",
      "other:plugin@0.4.0",
      "0.4.0",
      "",
    ] {
      assert!(!in_range(world, "moonlit:plugin@0.4.2"), "{world}");
    }
  }

  /// The range holds only because wasmtime links an import to a later patch version of the same minor version.
  #[test]
  fn wasmtime_links_an_earlier_patch_and_no_other_minor_version() {
    let engine = Engine::try_default().unwrap();
    let mut linker = engine.new_linker::<()>();
    linker
      .instance("moonlit:plugin/host@0.4.2")
      .unwrap()
      .func_wrap("ping", |_, (): ()| Ok(()))
      .unwrap();

    for (version, links) in [
      ("0.4.0", true),
      ("0.4.1", true),
      ("0.4.2", true),
      ("0.3.0", false),
      ("0.5.0", false),
    ] {
      let text = format!(r#"(component (import "moonlit:plugin/host@{version}" (instance (export "ping" (func)))))"#);
      let component = engine.load_component(&wat::parse_str(text).unwrap()).unwrap();
      assert_eq!(linker.instantiate_pre(&component).is_ok(), links, "wasmtime, {version}");
      assert_eq!(
        in_range(&format!("moonlit:plugin@{version}"), "moonlit:plugin@0.4.2"),
        links,
        "in_range, {version}"
      );
    }
  }

  #[test]
  fn supports_the_shipped_contract_and_not_the_next_patch() {
    assert!(supports(PLUGIN_WORLD));
    let mut next = contract_version(PLUGIN_WORLD).unwrap();
    next.patch += 1;
    assert!(!supports(&format!("moonlit:plugin@{next}")));
  }

  #[test]
  fn the_shipped_contract_is_not_newer_than_itself() {
    assert!(!is_newer(PLUGIN_WORLD));
  }

  #[test]
  fn mismatch_suggests_upgrading_only_for_a_newer_contract() {
    let current = contract_version(PLUGIN_WORLD).unwrap();
    for version in [
      Version::new(current.major, current.minor, current.patch + 1),
      Version::new(current.major, current.minor + 1, 0),
    ] {
      let message = WorldMismatch {
        found: Some(format!("moonlit:plugin@{version}")),
      }
      .to_string();
      assert!(message.ends_with(" — upgrade the CLI"), "{message}");
    }
    for found in [
      Some("moonlit:plugin@0.3.0".to_string()),
      Some("moonlit:plugin@unknown".to_string()),
      None,
    ] {
      let message = WorldMismatch { found }.to_string();
      assert!(!message.contains("upgrade the CLI"), "{message}");
    }
  }

  #[test]
  fn component_without_moonlit_imports_has_no_world() {
    let bytes = wat::parse_str("(component)").unwrap();
    assert_eq!(component_world(&bytes, PLUGIN_WORLD).unwrap(), None);
  }

  #[test]
  fn check_returns_the_contract_a_component_targets() {
    assert_eq!(check(&fixture("test_plugin.wasm")).unwrap(), "moonlit:plugin@0.4.0");
  }

  #[test]
  fn check_refuses_an_older_contract_and_none() {
    assert!(matches!(
      check(&fixture("test_plugin_v0_3.wasm")),
      Err(WorldError::Mismatch(WorldMismatch { found: Some(ref w) })) if w == "moonlit:plugin@0.3.0"
    ));
    let none = check(&wat::parse_str("(component)").unwrap()).unwrap_err();
    assert!(
      matches!(none, WorldError::Mismatch(WorldMismatch { found: None })),
      "{none:?}"
    );
    assert_eq!(
      none.to_string(),
      "built for an unknown plugin contract, this CLI supports moonlit:plugin@0.4.0"
    );
    assert!(matches!(check(b"not wasm"), Err(WorldError::Load(_))));
  }

  #[test]
  fn mixed_contract_imports_report_the_unsupported_one_in_any_order() {
    for versions in [["0.4.0", "0.3.0"], ["0.3.0", "0.4.0"]] {
      let bytes = component_importing(&versions);
      assert_eq!(
        component_world(&bytes, PLUGIN_WORLD).unwrap().as_deref(),
        Some("moonlit:plugin@0.3.0"),
        "{versions:?}"
      );
      assert!(matches!(check(&bytes), Err(WorldError::Mismatch(_))), "{versions:?}");
    }
  }

  #[test]
  fn supported_imports_of_several_versions_report_the_highest_in_any_order() {
    for versions in [["0.4.0", "0.4.2"], ["0.4.2", "0.4.0"]] {
      assert_eq!(
        component_world(&component_importing(&versions), "moonlit:plugin@0.4.10")
          .unwrap()
          .as_deref(),
        Some("moonlit:plugin@0.4.2"),
        "{versions:?}"
      );
    }
  }

  #[test]
  fn garbage_bytes_are_a_load_error() {
    assert!(matches!(
      component_world(b"not wasm", PLUGIN_WORLD),
      Err(PluginError::Load(_))
    ));
  }
}

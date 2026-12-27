use moonlit_engine::plugin::publish::PLUGIN_WORLD;
use moonlit_engine::plugin::world::contract_version;
use semver::Version;
use std::path::{Path, PathBuf};
use wit_component::semver_check;
use wit_parser::{PackageId, Resolve, TypeDefKind, WorldId, WorldItem, WorldKey};

fn load() -> (Resolve, PackageId, WorldId) {
  let wit_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../pdk/wit");
  let mut resolve = Resolve::new();
  let (package_id, _paths) = resolve
    .push_dir(wit_dir)
    .expect("crates/pdk/wit must resolve (contract valid + WASI deps vendored)");
  let world_id = *resolve.packages[package_id]
    .worlds
    .get("plugin")
    .expect("package must define a `plugin` world");
  (resolve, package_id, world_id)
}

#[test]
fn package_is_moonlit_plugin_0_4_0() {
  let (resolve, package_id, _) = load();
  let name = &resolve.packages[package_id].name;
  assert_eq!(name.namespace, "moonlit");
  assert_eq!(name.name, "plugin");
  assert_eq!(name.version.as_ref().map(ToString::to_string).as_deref(), Some("0.4.0"));
}

/// Derives the expectation from the resolved package, so a new contract version cannot miss the constant.
#[test]
fn plugin_world_constant_matches_the_shipped_wit() {
  let (resolve, package_id, _) = load();
  let name = &resolve.packages[package_id].name;
  let expected = format!(
    "{}:{}@{}",
    name.namespace,
    name.name,
    name.version.as_ref().expect("the WIT package declares a version")
  );
  assert_eq!(
    moonlit_engine::plugin::publish::PLUGIN_WORLD,
    expected,
    "PLUGIN_WORLD must name the WIT this engine ships. A new contract version moves this constant, gets its record in \
     tests/fixtures/contracts, and must be accepted by the registry in the same window."
  );
}

/// Names of the fields declared by a `record` type in the `types` interface.
fn record_field_names<'a>(resolve: &'a Resolve, package_id: PackageId, record: &str) -> Vec<&'a str> {
  let interface_id = resolve.packages[package_id].interfaces["types"];
  let type_id = resolve.interfaces[interface_id].types[record];
  match &resolve.types[type_id].kind {
    TypeDefKind::Record(rec) => rec.fields.iter().map(|f| f.name.as_str()).collect(),
    other => panic!("`{record}` must be a record, found {other:?}"),
  }
}

#[test]
fn plugin_metadata_carries_optional_icon() {
  let (resolve, package_id, _) = load();
  let fields = record_field_names(&resolve, package_id, "plugin-metadata");
  assert!(
    fields.contains(&"icon"),
    "plugin-metadata must declare `icon`; fields = {fields:?}"
  );
}

#[test]
fn middleware_info_carries_optional_input_and_output_schema() {
  let (resolve, package_id, _) = load();
  let fields = record_field_names(&resolve, package_id, "middleware-info");
  assert!(
    fields.contains(&"input-schema"),
    "middleware-info must declare `input-schema`; fields = {fields:?}"
  );
  assert!(
    fields.contains(&"output-schema"),
    "middleware-info must declare `output-schema`; fields = {fields:?}"
  );
}

#[test]
fn world_exports_exactly_the_four_entrypoints() {
  let (resolve, _, world_id) = load();
  let world = &resolve.worlds[world_id];
  let mut exports: Vec<&str> = world
    .exports
    .iter()
    .filter_map(|(key, item)| match (key, item) {
      (WorldKey::Name(name), WorldItem::Function(_)) => Some(name.as_str()),
      _ => None,
    })
    .collect();
  exports.sort_unstable();
  assert_eq!(exports, ["describe", "execute", "init", "list-middlewares"]);
}

#[test]
fn types_interface_declares_the_abi_types() {
  let (resolve, package_id, _) = load();
  let types_id = resolve.packages[package_id].interfaces["types"];
  let types = &resolve.interfaces[types_id];
  for name in [
    "json-value",
    "log-level",
    "release-context",
    "middleware-result",
    "middleware-info",
    "plugin-metadata",
  ] {
    assert!(types.types.contains_key(name), "types is missing `{name}`");
  }
}

#[test]
fn host_and_process_interfaces_expose_expected_items() {
  let (resolve, package_id, _) = load();
  let pkg = &resolve.packages[package_id];

  let host = &resolve.interfaces[pkg.interfaces["host"]];
  for f in ["log", "get-config", "report-progress"] {
    assert!(host.functions.contains_key(f), "host is missing `{f}`");
  }

  let process = &resolve.interfaces[pkg.interfaces["process"]];
  for f in ["spawn", "run"] {
    assert!(process.functions.contains_key(f), "process is missing `{f}`");
  }
  assert!(process.types.contains_key("child"), "process is missing the `child` resource");
}

#[test]
fn world_imports_the_five_wasi_0_2_3_interfaces() {
  let (resolve, _, world_id) = load();
  let world = &resolve.worlds[world_id];
  let mut wasi: Vec<String> = world
    .imports
    .values()
    .filter_map(|item| match item {
      WorldItem::Interface { id, .. } => {
        let iface = &resolve.interfaces[*id];
        let pkg = &resolve.packages[iface.package?];
        (pkg.name.namespace == "wasi").then(|| {
          format!(
            "{}@{}",
            pkg.name.name,
            pkg.name.version.as_ref().map(ToString::to_string).unwrap_or_default()
          )
        })
      }
      _ => None,
    })
    .collect();
  wasi.sort_unstable();
  wasi.dedup();
  for expected in ["cli@0.2.3", "clocks@0.2.3", "filesystem@0.2.3", "http@0.2.3", "random@0.2.3"] {
    assert!(
      wasi.contains(&expected.to_string()),
      "world must import wasi:{expected}; imports = {wasi:?}"
    );
  }
}

#[test]
fn plugin_world_is_0_4_0() {
  assert_eq!(moonlit_engine::plugin::publish::PLUGIN_WORLD, "moonlit:plugin@0.4.0");
}

/// The engine binds `plugin-host`, so an interface that only `plugin` imports would load no plugin that uses it.
/// `plugin-host` leaves out wasi:http, which the engine links from wasmtime.
#[test]
fn the_host_world_matches_the_plugin_world() {
  let (resolve, package_id, plugin) = load();
  let host = resolve.packages[package_id].worlds["plugin-host"];
  let interfaces = |world: WorldId| -> Vec<String> {
    let imports = resolve.worlds[world].imports.keys();
    imports
      .map(|key| resolve.name_world_key(key))
      .filter(|name| !name.starts_with("wasi:http/"))
      .collect()
  };
  let (mut plugin_imports, mut host_imports) = (interfaces(plugin), interfaces(host));
  plugin_imports.sort_unstable();
  host_imports.sort_unstable();
  assert_eq!(
    host_imports, plugin_imports,
    "host.wit must import what the plugin world imports"
  );
  if let Err(error) = semver_check(resolve, host, plugin) {
    panic!("host.wit must export what the plugin world exports: {error:#}");
  }
}

/// The shipped contract beside one recorded version of it, as the `plugin` worlds (recorded, shipped) of one `Resolve`.
/// The record drops its version, since a `Resolve` holds a package name and version once.
fn beside_shipped(record: &Path) -> (Resolve, WorldId, WorldId) {
  let (mut resolve, _, shipped) = load();
  let version = record.file_stem().unwrap().to_str().unwrap();
  let text = std::fs::read_to_string(record).unwrap();
  let declaration = format!("package moonlit:plugin@{version};");
  assert!(
    text.contains(&declaration),
    "{} must declare `{declaration}`",
    record.display()
  );
  let package = resolve
    .push_source(
      &record.display().to_string(),
      &text.replace(&declaration, "package moonlit:plugin;"),
    )
    .unwrap();
  let recorded = resolve.packages[package].worlds["plugin"];
  (resolve, recorded, shipped)
}

/// The recorded contract versions of the minor version `PLUGIN_WORLD` names, oldest first.
fn records() -> Vec<(Version, PathBuf)> {
  let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/contracts");
  let mut records: Vec<(Version, PathBuf)> = std::fs::read_dir(folder)
    .unwrap()
    .map(|entry| entry.unwrap().path())
    .map(|path| (Version::parse(path.file_stem().unwrap().to_str().unwrap()).unwrap(), path))
    .collect();
  records.sort();
  records
}

/// The CLI loads a plugin built for any patch version up to its own, so each of them has a record here.
#[test]
fn every_supported_contract_version_is_recorded() {
  let shipped = contract_version(PLUGIN_WORLD).unwrap();
  let expected: Vec<Version> = (0..=shipped.patch)
    .map(|patch| Version::new(shipped.major, shipped.minor, patch))
    .collect();
  let recorded: Vec<Version> = records().into_iter().map(|(version, _)| version).collect();
  assert_eq!(
    recorded, expected,
    "tests/fixtures/contracts holds one WIT file per supported version"
  );
}

#[test]
fn the_shipped_contract_only_adds_to_every_supported_version() {
  for (version, path) in records() {
    let (resolve, recorded, shipped) = beside_shipped(&path);
    if let Err(error) = semver_check(resolve, recorded, shipped) {
      panic!("a plugin built for {version} no longer fits {PLUGIN_WORLD}; raise the minor version: {error:#}");
    }
  }
}

/// A released version never changes: an addition raises the patch version and gets a record of its own.
#[test]
fn the_shipped_contract_adds_nothing_to_its_own_record() {
  let (version, path) = records().pop().unwrap();
  let (resolve, recorded, shipped) = beside_shipped(&path);
  if let Err(error) = semver_check(resolve, shipped, recorded) {
    panic!("the WIT has more than {version} recorded; raise the patch version and record it: {error:#}");
  }
}

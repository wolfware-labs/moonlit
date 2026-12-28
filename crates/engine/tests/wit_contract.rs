use moonlit_engine::plugin::publish::PLUGIN_WORLD;
use moonlit_engine::plugin::world::contract_version;
use semver::Version;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use wit_component::{WitPrinter, semver_check};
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
    PLUGIN_WORLD, expected,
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
  assert_eq!(PLUGIN_WORLD, "moonlit:plugin@0.4.0");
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

/// A contract as WIT text without docs, version or source order, so two equal contracts have the same text.
fn contract_text(resolve: &Resolve, package: PackageId) -> String {
  let mut resolve = resolve.clone();
  let contract = &mut resolve.packages[package];
  contract.name.version = None;
  contract.worlds.retain(|name, _| name == "plugin");
  contract.interfaces.sort_keys();
  let world = contract.worlds["plugin"];
  for &id in contract.interfaces.values() {
    resolve.interfaces[id].types.sort_keys();
    resolve.interfaces[id].functions.sort_keys();
  }
  let mut imports = std::mem::take(&mut resolve.worlds[world].imports);
  imports.sort_by_cached_key(|key, _| resolve.name_world_key(key));
  resolve.worlds[world].imports = imports;
  let mut exports = std::mem::take(&mut resolve.worlds[world].exports);
  exports.sort_by_cached_key(|key, _| resolve.name_world_key(key));
  resolve.worlds[world].exports = exports;
  let mut printer = WitPrinter::default();
  printer.emit_docs(false).print(&resolve, package, &[]).unwrap();
  printer.output.to_string()
}

/// Takes out of `newer` what a patch version may add to `older`: imports, and types and functions of an interface that the
/// `plugin` world does not export.
fn drop_additions(resolve: &mut Resolve, older: PackageId, newer: PackageId) {
  resolve.packages[older].name.version = None;
  resolve.packages[newer].name.version = None;
  let recorded = resolve.packages[older].worlds["plugin"];
  let shipped = resolve.packages[newer].worlds["plugin"];

  let mut interfaces = std::mem::take(&mut resolve.packages[newer].interfaces);
  let original = &resolve.packages[older].interfaces;
  interfaces.retain(|name, _| original.contains_key(name));
  for (name, &id) in &interfaces {
    if resolve.worlds[shipped].exports.contains_key(&WorldKey::Interface(id)) {
      continue;
    }
    let mut types = std::mem::take(&mut resolve.interfaces[id].types);
    let mut functions = std::mem::take(&mut resolve.interfaces[id].functions);
    let previous = &resolve.interfaces[original[name]];
    types.retain(|key, _| previous.types.contains_key(key));
    functions.retain(|key, _| previous.functions.contains_key(key));
    resolve.interfaces[id].types = types;
    resolve.interfaces[id].functions = functions;
  }
  resolve.packages[newer].interfaces = interfaces;

  let mut imports = std::mem::take(&mut resolve.worlds[shipped].imports);
  let prior = &resolve.worlds[recorded].imports;
  let names: BTreeSet<_> = prior.keys().map(|key| resolve.name_world_key(key)).collect();
  let package = |item: &WorldItem| match item {
    WorldItem::Interface { id, .. } => Some(&resolve.packages[resolve.interfaces[*id].package?].name),
    _ => None,
  };
  imports.retain(|key, item| {
    if names.contains(&resolve.name_world_key(key)) {
      return true;
    }
    let Some(added) = package(item) else {
      return false;
    };
    prior
      .values()
      .filter_map(package)
      .any(|old| old.namespace == added.namespace && old.name == added.name && old.version != added.version)
  });
  resolve.worlds[shipped].imports = imports;
}

fn only_adds(resolve: &mut Resolve, older: PackageId, newer: PackageId) -> bool {
  drop_additions(resolve, older, newer);
  contract_text(resolve, older) == contract_text(resolve, newer)
}

fn edit(text: &str, from: &str, to: &str) -> String {
  assert_eq!(text.matches(from).count(), 1, "expected one occurrence of {from:?}");
  text.replace(from, to)
}

fn contract_pair(shipped: &Resolve, older: &str, newer: &str) -> (Resolve, PackageId, PackageId) {
  let declaration = format!("package {PLUGIN_WORLD};");
  let mut resolve = shipped.clone();
  let older = resolve
    .push_source("older.wit", &edit(older, &declaration, "package moonlit:plugin;"))
    .unwrap();
  let newer = resolve
    .push_source("newer.wit", &edit(newer, &declaration, "package moonlit:plugin@9.9.9;"))
    .unwrap();
  (resolve, older, newer)
}

#[test]
fn a_patch_version_may_only_add_imports() {
  let (shipped, _, _) = load();
  let wit = include_str!("../../pdk/wit/moonlit-plugin.wit");
  let change = |from: &str, to: &str| edit(wit, from, to);
  let log = "log: func(level: log-level, message: string);";
  let progress = "report-progress: func(message: string);";
  let reordered = edit(&change(progress, ""), log, &format!("{progress} {log}"));
  let spare = change("interface host {", "interface host { record spare { a: string }");
  let hooks = change(
    "world plugin {",
    "interface hooks { a: func(); } world plugin { export hooks;",
  );
  let more = change("world plugin {", "interface more { m: func(); } world plugin { import more;");
  let random = "import wasi:random/random@0.2.3;";
  let next = "
    package wasi:random@0.2.4 {
      interface random {
        get-random-bytes: func(len: u64) -> list<u8>;
        get-random-u64: func() -> u64;
      }
      interface extra { f: func(); }
    }";
  let replaced = change(random, "import wasi:random/random@0.2.4;") + next;
  let second = change(random, &format!("{random} import wasi:random/extra@0.2.4;")) + next;

  let mut wrong = Vec::new();
  for (name, older, newer, allowed) in [
    ("nothing changed", wit, wit.to_owned(), true),
    (
      "function added",
      wit,
      change("interface host {", "interface host { extra: func();"),
      true,
    ),
    ("unused type added", wit, spare.clone(), true),
    ("interface import added", wit, more, true),
    ("functions reordered", wit, reordered.clone(), true),
    ("import removed", wit, change(random, ""), false),
    ("function removed", wit, change(log, ""), false),
    ("resource method removed", wit, change("kill: func();", ""), false),
    (
      "export removed",
      wit,
      change("export describe: func() -> plugin-metadata;", ""),
      false,
    ),
    (
      "export added",
      wit,
      change("world plugin {", "world plugin { export extra: func();"),
      false,
    ),
    (
      "field added",
      wit,
      change("record command {", "record command { tty: bool,"),
      false,
    ),
    ("field removed", wit, change("step-name: string,", ""), false),
    ("case added", wit, change("warn, error }", "warn, error, fatal }"), false),
    ("case removed", wit, change("warn, error }", "warn }"), false),
    (
      "parameter renamed",
      wit,
      change(progress, "report-progress: func(text: string);"),
      false,
    ),
    (
      "parameter type changed",
      wit,
      change(progress, "report-progress: func(message: u32);"),
      false,
    ),
    ("unused type removed", &spare, wit.to_owned(), false),
    ("unused type changed", &spare, edit(&spare, "a: string }", "a: u32 }"), false),
    (
      "function added to an exported interface",
      &hooks,
      edit(&hooks, "a: func();", "a: func(); b: func();"),
      false,
    ),
    ("WASI version replaced", wit, replaced, false),
    ("second WASI version added", wit, second, false),
  ] {
    let (mut resolve, older, newer) = contract_pair(&shipped, older, &newer);
    if only_adds(&mut resolve, older, newer) != allowed {
      wrong.push(name);
    }
  }
  assert!(wrong.is_empty(), "wrong patch decisions: {wrong:?}");

  let unchanged = |text: &str| {
    let (resolve, older, newer) = contract_pair(&shipped, wit, text);
    contract_text(&resolve, older) == contract_text(&resolve, newer)
  };
  assert!(!unchanged(&spare), "unused type added");
  assert!(unchanged(&reordered), "functions reordered");
}

/// The shipped contract beside one recorded version of it, as the packages (recorded, shipped) of one `Resolve`.
/// The record drops its version, since a `Resolve` holds a package name and version once.
fn beside_shipped(record: &Path) -> (Resolve, PackageId, PackageId) {
  let (mut resolve, shipped, _) = load();
  let version = record.file_stem().unwrap().to_str().unwrap();
  let text = std::fs::read_to_string(record).unwrap();
  let declaration = format!("package moonlit:plugin@{version};");
  assert!(
    text.contains(&declaration),
    "{} must declare `{declaration}`",
    record.display()
  );
  let recorded = resolve
    .push_source(
      &record.display().to_string(),
      &text.replace(&declaration, "package moonlit:plugin;"),
    )
    .unwrap();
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
    let (mut resolve, recorded, shipped) = beside_shipped(&path);
    assert!(
      only_adds(&mut resolve, recorded, shipped),
      "{PLUGIN_WORLD} changes the contract recorded for {version}. To change it, raise the minor version.\n\
       Recorded:\n{}\nShipped without additions:\n{}",
      contract_text(&resolve, recorded),
      contract_text(&resolve, shipped)
    );
  }
}

/// A released version never changes: an addition raises the patch version and gets a record of its own.
#[test]
fn the_shipped_contract_adds_nothing_to_its_own_record() {
  let (version, path) = records().pop().unwrap();
  let (resolve, recorded, shipped) = beside_shipped(&path);
  let recorded = contract_text(&resolve, recorded);
  let shipped = contract_text(&resolve, shipped);
  assert!(
    recorded == shipped,
    "The WIT differs from the record for {version}. To add imports, raise the patch version and record it.\n\
     Recorded:\n{recorded}\nShipped:\n{shipped}"
  );
}

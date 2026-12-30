use moonlit_engine::plugin::world::{PLUGIN_WORLD, contract_version};
use semver::Version;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use wit_component::{WitPrinter, semver_check};
use wit_parser::{InterfaceId, PackageId, PackageName, Resolve, TypeDefKind, WorldId, WorldItem, WorldKey};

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

fn interface_of(item: &WorldItem) -> Option<InterfaceId> {
  match item {
    WorldItem::Interface { id, .. } => Some(*id),
    _ => None,
  }
}

/// The `plugin` world with every package it reaches, WASI included, so two contracts share nothing.
struct Contract {
  resolve: Resolve,
  package: PackageId,
}

impl Contract {
  fn shipped() -> Self {
    let (resolve, package, _) = load();
    Self { resolve, package }
  }

  fn parse(name: &str, text: &str) -> Self {
    let mut resolve = Resolve::new();
    let package = resolve
      .push_source(name, text)
      .unwrap_or_else(|error| panic!("{name}: {error:#}"));
    Self { resolve, package }
  }

  fn version(&self) -> &Version {
    let name = &self.resolve.packages[self.package].name;
    name.version.as_ref().expect("the contract declares a version")
  }

  fn world(&self) -> WorldId {
    self.resolve.packages[self.package].worlds["plugin"]
  }

  /// The interfaces the `plugin` world imports or exports. A `Resolve` lists the ones they use as imports too.
  fn interfaces(&self) -> BTreeSet<InterfaceId> {
    let world = &self.resolve.worlds[self.world()];
    let items = world.imports.values().chain(world.exports.values());
    items.filter_map(interface_of).collect()
  }

  fn package_of(&self, interface: InterfaceId) -> &PackageName {
    let package = self.resolve.interfaces[interface].package;
    &self.resolve.packages[package.expect("WIT text has no interface outside a package")].name
  }

  /// One WIT file that parses alone, without docs or source order, so two equal contracts have the same text.
  fn text(&self) -> String {
    let (world, interfaces) = (self.world(), self.interfaces());
    let mut resolve = self.resolve.clone();
    for (_, package) in &mut resolve.packages {
      package.worlds.retain(|_, id| *id == world);
      package.interfaces.retain(|_, id| interfaces.contains(id));
      package.interfaces.sort_keys();
    }
    for &id in &interfaces {
      resolve.interfaces[id].types.sort_keys();
      resolve.interfaces[id].functions.sort_keys();
    }
    let mut imports = std::mem::take(&mut resolve.worlds[world].imports);
    let mut exports = std::mem::take(&mut resolve.worlds[world].exports);
    imports.sort_by_cached_key(|key, _| resolve.name_world_key(key));
    exports.sort_by_cached_key(|key, _| resolve.name_world_key(key));
    resolve.worlds[world].imports = imports;
    resolve.worlds[world].exports = exports;

    let packages = resolve.packages.iter();
    let mut wasi: Vec<PackageId> = packages
      .filter(|(id, package)| *id != self.package && !package.interfaces.is_empty())
      .map(|(id, _)| id)
      .collect();
    wasi.sort_by_cached_key(|&id| resolve.packages[id].name.to_string());
    let mut printer = WitPrinter::default();
    printer.emit_docs(false).print(&resolve, self.package, &wasi).unwrap();
    printer.output.to_string()
  }

  /// Takes out what a patch version may add to `older`: imports, and types and functions of a `moonlit:plugin` interface
  /// that the world does not export. Anything else it adds stays, and so makes the texts differ.
  fn without_additions_to(mut self, older: &Contract) -> Self {
    let world = self.world();
    self.resolve.packages[self.package].name.version = Some(older.version().clone());

    let exports = self.resolve.worlds[world].exports.values();
    let exported: BTreeSet<InterfaceId> = exports.filter_map(interface_of).collect();
    let known = &older.resolve.packages[older.package].interfaces;
    for (name, &id) in &self.resolve.packages[self.package].interfaces {
      if let (Some(&before), false) = (known.get(name), exported.contains(&id)) {
        let before = &older.resolve.interfaces[before];
        let interface = &mut self.resolve.interfaces[id];
        interface.types.retain(|name, _| before.types.contains_key(name));
        interface.functions.retain(|name, _| before.functions.contains_key(name));
      }
    }

    let imports = older.resolve.worlds[older.world()].imports.keys();
    let imports: BTreeSet<String> = imports.map(|key| older.resolve.name_world_key(key)).collect();
    let packages: Vec<&PackageName> = older.interfaces().iter().map(|&id| older.package_of(id)).collect();
    let another_version = |added: &PackageName| {
      let mut same = packages
        .iter()
        .filter(|old| old.namespace == added.namespace && old.name == added.name);
      same.any(|old| old.version != added.version)
    };
    let mut kept = std::mem::take(&mut self.resolve.worlds[world].imports);
    kept.retain(|key, item| {
      imports.contains(&self.resolve.name_world_key(key))
        || matches!(item, WorldItem::Interface { id, .. } if another_version(self.package_of(*id)))
    });
    self.resolve.worlds[world].imports = kept;
    self
  }
}

/// Where two contract texts part, with the lines around it.
fn first_difference(recorded: &str, shipped: &str) -> String {
  let lines = recorded.lines().zip(shipped.lines());
  let at = lines.take_while(|(recorded, shipped)| recorded == shipped).count();
  let excerpt = |text: &str| {
    let lines: Vec<&str> = text.lines().skip(at.saturating_sub(3)).take(7).collect();
    lines.join("\n")
  };
  format!("Recorded:\n{}\n\nShipped:\n{}", excerpt(recorded), excerpt(shipped))
}

fn edit(text: &str, from: &str, to: &str) -> String {
  assert_eq!(text.matches(from).count(), 1, "expected one occurrence of {from:?}");
  text.replace(from, to)
}

fn is_patch(older: &str, newer: &str) -> bool {
  let newer = edit(newer, &format!("package {PLUGIN_WORLD};"), "package moonlit:plugin@9.9.9;");
  let (older, newer) = (Contract::parse("older.wit", older), Contract::parse("newer.wit", &newer));
  newer.without_additions_to(&older).text() == older.text()
}

fn wasi_cases(wit: &str) -> [(&'static str, &str, String, bool); 7] {
  let change = |from: &str, to: &str| edit(wit, from, to);
  let random = "import wasi:random/random@0.2.3;";
  let random_u64 = "get-random-u64: func() -> u64;";
  let insecure = "interface insecure { @since(version = 0.2.0) r: func() -> u64; } @since(version = 0.2.0) interface random {";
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
  let new_package = change(random, &format!("{random} import wasi:config/store@0.2.0;"))
    + "package wasi:config@0.2.0 { interface store { get: func() -> string; } }";
  let new_interface = edit(
    &change(random, &format!("{random} import wasi:random/insecure@0.2.3;")),
    "interface random {",
    insecure,
  );

  [
    ("WASI package import added", wit, new_package, true),
    ("WASI interface import added", wit, new_interface, true),
    ("import removed", wit, change(random, ""), false),
    ("WASI version replaced", wit, replaced, false),
    ("second WASI version added", wit, second, false),
    (
      "WASI function changed",
      wit,
      change(random_u64, "get-random-u64: func() -> u32;"),
      false,
    ),
    (
      "function added to a WASI interface",
      wit,
      change(random_u64, &format!("{random_u64} extra: func();")),
      false,
    ),
  ]
}

#[test]
fn a_patch_version_may_only_add_imports() {
  let wit: &str = &Contract::shipped().text();
  let change = |from: &str, to: &str| edit(wit, from, to);
  let log = "log: func(level: log-level, message: string);";
  let progress = "report-progress: func(message: string);";
  let reordered = edit(&change(progress, ""), log, &format!("{progress} {log}"));
  let spare = change("interface host {", "interface host { record spare { a: string }");
  let more = change("world plugin {", "interface more { m: func(); } world plugin { import more;");
  let cases = [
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
    (
      "case added",
      wit,
      change("enum stdio-stream {", "enum stdio-stream { both,"),
      false,
    ),
    ("case removed", wit, change("debug,", ""), false),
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
  ];

  let mut wrong = Vec::new();
  for (name, older, newer, allowed) in cases.into_iter().chain(wasi_cases(wit)) {
    if is_patch(older, &newer) != allowed {
      wrong.push(name);
    }
  }
  assert!(wrong.is_empty(), "wrong patch decisions: {wrong:?}");

  let unchanged = |text: &str| Contract::parse("newer.wit", text).text() == wit;
  assert!(!unchanged(&spare), "unused type added");
  assert!(unchanged(&reordered), "functions reordered");
  assert!(unchanged(&wit.replace('\n', "\r\n")), "Windows line endings");
}

/// A plugin built for the older version lacks what the interface gained, whatever name the world exports it under.
#[test]
fn an_exported_interface_may_not_grow() {
  let wit = Contract::shipped().text();
  let mut wrong = Vec::new();
  for export in ["export hooks;", "export first: hooks;"] {
    let hooks = format!("interface hooks {{ a: func(); }} world plugin {{ {export}");
    let older = edit(&wit, "world plugin {", &hooks);
    for addition in ["b: func();", "type b = u32;"] {
      let newer = edit(&older, "a: func();", &format!("a: func(); {addition}"));
      if is_patch(&older, &newer) {
        wrong.push(format!("{export} {addition}"));
      }
    }
  }
  assert!(wrong.is_empty(), "allowed as a patch: {wrong:?}");
}

const RECORD: &str = "cargo test -p moonlit-engine --test wit_contract record_the_shipped_contract -- --ignored";

fn records_folder() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/contracts")
}

/// The recorded contracts of the minor version `PLUGIN_WORLD` names, oldest first.
fn records() -> Vec<Contract> {
  let mut records: Vec<Contract> = fs::read_dir(records_folder())
    .unwrap()
    .map(|entry| {
      let path = entry.unwrap().path();
      let name = path.display().to_string();
      let record = Contract::parse(&name, &fs::read_to_string(&path).unwrap());
      let version = record.version().to_string();
      assert_eq!(path.file_stem().unwrap().to_str(), Some(version.as_str()), "{name}");
      record
    })
    .collect();
  records.sort_by(|a, b| a.version().cmp(b.version()));
  records
}

/// Adds the record of a new contract version. It never replaces one, since a released version does not change.
#[test]
#[ignore = "writes the record of a new contract version"]
fn record_the_shipped_contract() {
  let shipped = Contract::shipped();
  let path = records_folder().join(format!("{}.wit", shipped.version()));
  let mut file = File::create_new(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
  file.write_all(shipped.text().as_bytes()).unwrap();
}

/// The CLI loads a plugin built for any patch version up to its own, so each of them has a record here.
#[test]
fn every_supported_contract_version_is_recorded() {
  let shipped = contract_version(PLUGIN_WORLD).unwrap();
  let expected: Vec<Version> = (0..=shipped.patch)
    .map(|patch| Version::new(shipped.major, shipped.minor, patch))
    .collect();
  let recorded: Vec<Version> = records().iter().map(|record| record.version().clone()).collect();
  assert_eq!(
    recorded, expected,
    "tests/fixtures/contracts holds one WIT file per supported version. To add the shipped one, run:\n{RECORD}\n\
     After a new minor version, delete the older files."
  );
}

#[test]
fn the_shipped_contract_only_adds_to_every_supported_version() {
  for record in records() {
    let recorded = record.text();
    let shipped = Contract::shipped().without_additions_to(&record).text();
    assert!(
      recorded == shipped,
      "{PLUGIN_WORLD} changes the contract recorded for {}. To change it, raise the minor version.\n{}",
      record.version(),
      first_difference(&recorded, &shipped)
    );
  }
}

/// A released version never changes: an addition raises the patch version and gets a record of its own.
#[test]
fn the_shipped_contract_adds_nothing_to_its_own_record() {
  let record = records().pop().expect("the shipped contract is recorded");
  let (recorded, shipped) = (record.text(), Contract::shipped().text());
  assert!(
    recorded == shipped,
    "The WIT differs from the record for {}. To add imports, raise the patch version, then run:\n{RECORD}\n{}",
    record.version(),
    first_difference(&recorded, &shipped)
  );
}

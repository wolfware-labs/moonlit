//! The plugin kit and `moonlit plugin new` tell authors how a later step reads an output.
//!
//! Runs every expression they document, so none can name a form the engine does not have.

#[path = "support/isolated.rs"]
mod isolated;

use std::fs;

const KIT_DOCS: [(&str, &str); 3] = [
  ("crates/pdk/README.md", include_str!("../../pdk/README.md")),
  ("crates/pdk/src/middleware.rs", include_str!("../../pdk/src/middleware.rs")),
  ("crates/pdk/src/result.rs", include_str!("../../pdk/src/result.rs")),
];

/// The code spans that hold a `<step>` or `<field>` placeholder. A span may wrap over lines.
fn documented_expressions(source: &str, text: &str) -> Vec<String> {
  let lines: Vec<_> = text
    .lines()
    .map(str::trim)
    .map(|line| line.trim_start_matches("///").trim_start_matches("//!").trim_start())
    .filter(|line| !line.starts_with("```"))
    .collect();
  let text = lines.join(" ");
  assert!(
    text.matches('`').count().is_multiple_of(2),
    "{source} has an unpaired backtick"
  );
  text
    .split('`')
    .skip(1)
    .step_by(2)
    .filter(|span| span.contains("<step>") || span.contains("<field>"))
    .map(str::to_string)
    .collect()
}

#[test]
fn a_wrapped_code_span_is_read_whole() {
  let text = "/// A `wrapped\n/// span`, then `$(output:<step>:<field>) ==\n/// 'x'`.";
  assert_eq!(documented_expressions("a doc", text), ["$(output:<step>:<field>) == 'x'"]);
}

#[test]
#[should_panic(expected = "a doc has an unpaired backtick")]
fn an_unpaired_backtick_is_refused() {
  documented_expressions("a doc", "One ` alone, then `$(output:<step>:<field>)`.");
}

fn scaffolded_lib() -> String {
  let dir = tempfile::tempdir().unwrap();
  isolated::moonlit()
    .current_dir(dir.path())
    .args(["plugin", "new", "demo"])
    .assert()
    .success();
  fs::read_to_string(dir.path().join("demo/src/lib.rs")).unwrap()
}

/// Runs `steps` with the sample plugin and returns the names of those that were not skipped.
fn steps_that_ran(steps: &str) -> Vec<String> {
  let dir = tempfile::tempdir().unwrap();
  fs::copy(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/fixtures/pdk_sample.wasm"),
    dir.path().join("pdk_sample.wasm"),
  )
  .unwrap();
  let release = format!("name: docs\nplugins:\n  - name: sample\n    url: file://pdk_sample.wasm\nstages:\n  docs:\n{steps}");
  fs::write(dir.path().join("release.yml"), release).unwrap();
  let run = isolated::moonlit()
    .current_dir(dir.path())
    .args(["run", "--output", "json"])
    .assert()
    .success();

  let stdout = String::from_utf8(run.get_output().stdout.clone()).unwrap();
  println!("{stdout}");
  stdout
    .lines()
    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
    // A skipped step finishes too, so only `skipped: false` shows that the condition held.
    .filter(|event| event["type"] == "step_finished" && event["result"]["skipped"] == false)
    .map(|event| event["step"].as_str().unwrap().to_string())
    .collect()
}

/// A step that publishes `label`, which `echo` copies from its config.
fn publisher(name: &str, label: &str) -> String {
  format!("    - name: \"{name}\"\n      run: sample.echo\n      config:\n        label: \"{label}\"\n")
}

/// A step that runs only when `expression` reads the label `hi`.
fn reader(name: &str, expression: &str) -> String {
  format!("    - name: \"{name}\"\n      run: sample.echo\n      condition: \"{expression} == 'hi'\"\n")
}

#[test]
fn documented_output_expressions_read_the_output() {
  let scaffold = scaffolded_lib();
  let mut documented = Vec::new();
  for (source, text) in KIT_DOCS.into_iter().chain([("the scaffolded src/lib.rs", scaffold.as_str())]) {
    let expressions = documented_expressions(source, text);
    assert!(!expressions.is_empty(), "{source} documents no output expression");
    documented.extend(expressions.into_iter().map(|expression| (source, expression)));
  }

  // The published `label` stands in for the field each text names.
  let mut steps = publisher("first", "hi");
  let mut readers = Vec::new();
  for (index, (source, expression)) in documented.iter().enumerate() {
    let real = expression
      .replace("<step>", "first")
      .replace("<field>", "label")
      .replace("greeting", "label");
    let name = format!("condition-{index}");
    steps += &reader(&name, &real);
    readers.push((name, source, expression));
    // Only `$(...)` is replaced in a step's config.
    if real.starts_with("$(") {
      let name = format!("config-{index}");
      steps += &publisher(&format!("copy-{index}"), &real);
      steps += &reader(&name, &format!("$(output:copy-{index}:label)"));
      readers.push((name, source, expression));
    }
  }

  let ran = steps_that_ran(&steps);
  readers.retain(|(name, ..)| !ran.contains(name));
  assert!(readers.is_empty(), "these do not read the output: {readers:#?}");
}

#[test]
fn each_form_reads_the_step_names_the_readme_gives_it() {
  let names = [
    "my_Step2",
    "my-step",
    "two words",
    "build.image",
    "1st",
    "package",
    "a:b",
    "a)b",
  ];
  let mut steps = String::new();
  for name in names {
    steps += &publisher(name, "hi");
    steps += &reader(&format!("placeholder {name}"), &format!("$(output:{name}:label)"));
    steps += &reader(&format!("dotted {name}"), &format!("output.{name}.label"));
  }

  let ran = steps_that_ran(&steps);
  let read_by = |form: &str| -> Vec<_> {
    let read = |name: &&str| ran.contains(&format!("{form} {name}"));
    names.into_iter().filter(read).collect()
  };
  assert_eq!(read_by("dotted"), ["my_Step2"]);
  assert_eq!(
    read_by("placeholder"),
    ["my_Step2", "my-step", "two words", "build.image", "1st", "package"]
  );
}

//! The plugin kit and `moonlit plugin new` tell authors how a later step reads an output.
//!
//! Runs every expression they document, so none can name a form the engine does not have.

#[path = "support/isolated.rs"]
mod isolated;

use std::fmt::Write as _;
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

#[test]
fn documented_output_expressions_read_the_output() {
  let scaffold = scaffolded_lib();
  let mut documented = Vec::new();
  for (source, text) in KIT_DOCS.into_iter().chain([("the scaffolded src/lib.rs", scaffold.as_str())]) {
    let expressions = documented_expressions(source, text);
    assert!(!expressions.is_empty(), "{source} documents no output expression");
    documented.extend(expressions.into_iter().map(|expression| (source, expression)));
  }

  // `echo` publishes its `label` input, which stands in for the field each text names.
  let mut release = String::from(
    "name: docs\nplugins:\n  - name: sample\n    url: file://pdk_sample.wasm\nstages:\n  docs:\n    - name: first\n      run: sample.echo\n      config:\n        label: hi\n",
  );
  for (index, (_, expression)) in documented.iter().enumerate() {
    let real = expression
      .replace("<step>", "first")
      .replace("<field>", "label")
      .replace("greeting", "label");
    write!(
      release,
      "    - name: reader-{index}\n      run: sample.echo\n      condition: \"{real} == 'hi'\"\n"
    )
    .unwrap();
  }

  let dir = tempfile::tempdir().unwrap();
  fs::copy(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/fixtures/pdk_sample.wasm"),
    dir.path().join("pdk_sample.wasm"),
  )
  .unwrap();
  fs::write(dir.path().join("release.yml"), release).unwrap();
  let run = isolated::moonlit()
    .current_dir(dir.path())
    .args(["run", "--output", "json"])
    .assert()
    .success();

  let stdout = String::from_utf8(run.get_output().stdout.clone()).unwrap();
  let events: Vec<serde_json::Value> = stdout.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
  let unread: Vec<_> = documented
    .iter()
    .enumerate()
    .filter(|(index, _)| {
      // A skipped step finishes too, so only `skipped: false` shows that the condition held.
      !events.iter().any(|event| {
        event["type"] == "step_finished" && event["step"] == format!("reader-{index}") && event["result"]["skipped"] == false
      })
    })
    .map(|(_, documented)| documented)
    .collect();
  assert!(unread.is_empty(), "these do not read the output: {unread:#?}\n{stdout}");
}

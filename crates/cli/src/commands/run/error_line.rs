use miette::Diagnostic;
use serde_json::{Value, json};
use std::io::{self, Write};

pub(super) fn write_json_error(
  mut out: impl Write,
  error: &dyn Diagnostic,
  exit_code: i32,
  plugins: Option<Value>,
) -> io::Result<()> {
  let mut line = json!({ "type": "error", "message": error.to_string(), "exit_code": exit_code });
  if let Some(code) = error.code() {
    line["code"] = Value::String(code.to_string());
  }
  if let Some(plugins) = plugins {
    line["plugins"] = plugins;
  }
  writeln!(out, "{line}")
}

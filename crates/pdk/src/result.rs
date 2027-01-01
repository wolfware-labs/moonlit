//! Middleware errors and the result observed by tests and the host.

use std::fmt;

use crate::{FilePathError, config::ConfigError};

/// The failure message for one middleware call.
///
/// Use `?` for kit errors. For I/O errors, include the operation and the
/// file name in the message before propagating the error.
#[derive(Debug)]
pub struct MiddlewareError(String);

impl fmt::Display for MiddlewareError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.0)
  }
}

impl std::error::Error for MiddlewareError {}

impl From<String> for MiddlewareError {
  fn from(message: String) -> Self {
    Self(message)
  }
}

impl From<&str> for MiddlewareError {
  fn from(message: &str) -> Self {
    Self(message.to_owned())
  }
}

impl From<FilePathError> for MiddlewareError {
  fn from(error: FilePathError) -> Self {
    Self(error.to_string())
  }
}

impl From<ConfigError> for MiddlewareError {
  fn from(error: ConfigError) -> Self {
    Self(error.to_string())
  }
}

/// The outcome of a call to [`testing::run`](crate::testing::run).
///
/// Inspect the status, error and warnings here. [`Self::into_wit`] also
/// serializes the output and reports any serialization error.
///
/// # Examples
///
/// ```
/// use moonlit_pdk::prelude::*;
/// use moonlit_pdk::testing::{MockHost, run};
///
/// #[derive(Default)]
/// struct Tag;
///
/// impl Middleware for Tag {
///     const NAME: &'static str = "tag";
///     type Input = bool;
///     type Output = NoOutput;
///
///     fn execute(&self, ctx: &Context, force: bool) -> Result<NoOutput, MiddlewareError> {
///         if !force {
///             return Err("tag already exists".into());
///         }
///         ctx.add_warning("`force` is deprecated");
///         Ok(NoOutput {})
///     }
/// }
///
/// let host = MockHost::new();
/// let ctx = Context::new(&host, "/work".into(), "tag".into());
/// let ok = run(&Tag, &ctx, true);
/// assert!(ok.is_success());
/// assert_eq!(ok.warnings(), ["`force` is deprecated"]);
///
/// let failed = run(&Tag, &ctx, false);
/// assert!(!failed.is_success());
/// assert_eq!(failed.error_message(), Some("tag already exists"));
/// ```
#[must_use = "inspect the middleware result for errors and warnings"]
pub struct MiddlewareResult<T> {
  successful: bool,
  error_message: Option<String>,
  warnings: Vec<String>,
  output: Option<T>,
}

impl<T: serde::Serialize> MiddlewareResult<T> {
  pub(crate) fn from_execution(execution: Result<T, MiddlewareError>, warnings: Vec<String>) -> Self {
    let mut result = match execution {
      Ok(output) => Self::ok(output),
      Err(error) => Self::failure(error.0),
    };
    result.warnings = warnings;
    result
  }

  fn ok(output: T) -> Self {
    Self {
      successful: true,
      error_message: None,
      warnings: Vec::new(),
      output: Some(output),
    }
  }
}

impl<T> MiddlewareResult<T> {
  pub(crate) fn failure(msg: impl Into<String>) -> Self {
    Self {
      successful: false,
      error_message: Some(msg.into()),
      warnings: Vec::new(),
      output: None,
    }
  }

  #[cfg(test)]
  fn with_warning(mut self, msg: impl Into<String>) -> Self {
    self.warnings.push(msg.into());
    self
  }

  /// Whether the middleware returned `Ok` before serialization.
  #[must_use]
  pub fn is_success(&self) -> bool {
    self.successful
  }

  /// The failure message, if this result is a failure.
  #[must_use]
  pub fn error_message(&self) -> Option<&str> {
    self.error_message.as_deref()
  }

  /// Warnings attached to this result.
  #[must_use]
  pub fn warnings(&self) -> &[String] {
    &self.warnings
  }
}

impl<T: serde::Serialize> MiddlewareResult<T> {
  /// Convert to the WIT record. The typed output is serialized to a JSON
  /// object and spread into the `(key, json-text)` output list (the field
  /// names become the map keys, so `$(output:<step>:<field>)` resolves). A
  /// non-object output or a serialization error degrades to a loud failure.
  #[must_use]
  pub fn into_wit(self) -> crate::bindings::MiddlewareResult {
    let mut output: Vec<(String, String)> = Vec::new();
    if let Some(value) = self.output {
      match serde_json::to_value(&value) {
        Ok(serde_json::Value::Object(map)) => {
          for (k, v) in map {
            output.push((k, v.to_string()));
          }
        }
        // `NoOutput`-like empties (`{}`) land here as an object with no
        // entries; `()` serializes to Null. Both mean "no outputs".
        Ok(serde_json::Value::Null) => {}
        Ok(other) => {
          return crate::bindings::MiddlewareResult {
            successful: false,
            error_message: Some(format!("middleware output must serialize to a JSON object, got {other}")),
            warnings: self.warnings,
            output: Vec::new(),
          };
        }
        Err(e) => {
          return crate::bindings::MiddlewareResult {
            successful: false,
            error_message: Some(format!("output serialization failed: {e}")),
            warnings: self.warnings,
            output: Vec::new(),
          };
        }
      }
    }
    crate::bindings::MiddlewareResult {
      successful: self.successful,
      error_message: self.error_message,
      warnings: self.warnings,
      output,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn middleware_error_shows_its_message() {
    let config_error = crate::config::from_json_value::<crate::NoInput>("[]")
      .err()
      .expect("expected a config error");
    for (error, expected) in [
      (MiddlewareError::from("literal error"), "literal error"),
      (MiddlewareError::from(String::from("owned error")), "owned error"),
      (
        MiddlewareError::from(FilePathError::Parent),
        "file path must not contain a parent segment",
      ),
      (MiddlewareError::from(config_error), "config error: expected object, got []"),
    ] {
      assert_eq!(error.to_string(), expected);
    }
  }

  #[test]
  fn middleware_error_keeps_a_borrowed_message() {
    let message = String::from("borrowed error");
    let error = MiddlewareError::from(message.as_str());
    drop(message);
    assert_eq!(error.to_string(), "borrowed error");
  }

  #[test]
  fn ok_is_successful_no_warnings() {
    let w = MiddlewareResult::ok(()).into_wit();
    assert!(w.successful);
    assert!(w.error_message.is_none());
    assert!(w.warnings.is_empty());
    assert!(w.output.is_empty());
  }

  #[test]
  fn no_output_serializes_to_empty() {
    let w = MiddlewareResult::ok(crate::NoOutput {}).into_wit();
    assert!(w.successful);
    assert!(w.output.is_empty());
  }

  #[test]
  fn failure_carries_message_and_is_not_successful() {
    let w = MiddlewareResult::<()>::failure("boom").into_wit();
    assert!(!w.successful);
    assert_eq!(w.error_message.as_deref(), Some("boom"));
  }

  #[test]
  fn with_warning_is_chainable() {
    let w = MiddlewareResult::ok(()).with_warning("careful").into_wit();
    assert!(w.successful);
    assert_eq!(w.warnings, vec!["careful".to_string()]);
  }

  #[test]
  fn typed_output_spreads_fields_into_json_values() {
    #[derive(serde::Serialize)]
    struct Out {
      tag: String,
      count: u32,
    }
    let w = MiddlewareResult::ok(Out {
      tag: "v1.2.3".to_string(),
      count: 7,
    })
    .into_wit();
    assert!(w.successful);
    // json-value is JSON text; strings are quoted, numbers bare.
    let map: std::collections::HashMap<_, _> = w.output.into_iter().collect();
    assert_eq!(map["tag"], "\"v1.2.3\"");
    assert_eq!(map["count"], "7");
  }

  #[test]
  fn accessors_expose_outcome() {
    let ok = MiddlewareResult::ok(()).with_warning("w");
    assert!(ok.is_success());
    assert_eq!(ok.error_message(), None);
    assert_eq!(ok.warnings(), &["w".to_string()]);

    let bad = MiddlewareResult::<()>::failure("boom");
    assert!(!bad.is_success());
    assert_eq!(bad.error_message(), Some("boom"));
    assert!(bad.warnings().is_empty());
  }

  #[test]
  fn output_serialize_error_degrades_to_failure() {
    // A field whose value can't be JSON-encoded (non-string map keys) makes
    // `serde_json::to_value` error, which `into_wit` surfaces as a failure.
    #[derive(serde::Serialize)]
    struct Bad {
      bad: std::collections::HashMap<(i32, i32), i32>,
    }
    let mut bad = std::collections::HashMap::new();
    bad.insert((1, 2), 3);
    let w = MiddlewareResult::ok(Bad { bad }).into_wit();
    assert!(!w.successful);
    assert!(
      w.error_message.as_deref().unwrap().contains("serialization"),
      "message should indicate a serialization failure; got {:?}",
      w.error_message
    );
  }

  #[test]
  fn non_object_output_degrades_to_failure() {
    let w = MiddlewareResult::ok(42).with_warning("kept").into_wit();
    assert!(!w.successful);
    assert_eq!(
      w.error_message.as_deref(),
      Some("middleware output must serialize to a JSON object, got 42")
    );
    assert_eq!(w.warnings, vec!["kept".to_string()]);
    assert!(w.output.is_empty());
  }

  #[test]
  fn result_keeps_warnings() {
    #[derive(serde::Serialize)]
    struct Output {
      count: u32,
    }

    fn serialize<T: serde::Serialize>(output: T) -> crate::bindings::MiddlewareResult {
      let warnings = vec!["first".into(), "second".into()];
      let result = MiddlewareResult::from_execution(Ok(output), warnings).into_wit();
      assert_eq!(result.warnings, ["first", "second"]);
      result
    }

    let object = serialize(Output { count: 7 });
    assert!(object.successful);
    assert!(object.error_message.is_none());
    assert_eq!(object.output, [("count".to_string(), "7".to_string())]);

    for empty in [serialize(crate::NoOutput {}), serialize(())] {
      assert!(empty.successful);
      assert!(empty.error_message.is_none());
      assert!(empty.output.is_empty());
    }
    let bad = std::collections::HashMap::from([((1, 2), 3)]);
    for (failed, message) in [
      (serialize(42), "middleware output must serialize to a JSON object, got 42"),
      (serialize(bad), "output serialization failed: key must be a string"),
    ] {
      assert!(!failed.successful);
      assert_eq!(failed.error_message.as_deref(), Some(message));
      assert!(failed.output.is_empty());
    }
  }
}

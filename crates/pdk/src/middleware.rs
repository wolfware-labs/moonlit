//! The middleware authoring trait.

use crate::{Context, MiddlewareError};

/// One step a pipeline can `run:`. Implement it on a `Default` unit struct.
///
/// # Examples
///
/// ```
/// use moonlit_pdk::prelude::*;
/// use moonlit_pdk::testing::{run, MockHost};
///
/// #[derive(Deserialize, Default, schemars::JsonSchema)]
/// #[serde(default)]
/// struct Input { name: String }
///
/// #[derive(Serialize, schemars::JsonSchema)]
/// struct Output { greeting: String }
///
/// #[derive(Default)]
/// struct Greet;
///
/// impl Middleware for Greet {
///     const NAME: &'static str = "greet";
///     const DESCRIPTION: &'static str = "Greets someone by name";
///     type Input = Input;
///     type Output = Output;
///
///     fn execute(&self, ctx: &Context, input: Input) -> Result<Output, MiddlewareError> {
///         ctx.log_info(&format!("greeting {}", input.name));
///         Ok(Output { greeting: format!("hello {}", input.name) })
///     }
/// }
///
/// let host = MockHost::new();
/// let ctx = Context::new(&host, "/work".into(), "step".into());
/// assert!(run(&Greet, &ctx, Input { name: "ada".into() }).is_success());
/// assert_eq!(host.logs()[0].1, "greeting ada");
/// ```
pub trait Middleware: Default {
  /// The `run:` reference name (e.g. `latest-tag`), unique within the plugin.
  const NAME: &'static str;
  /// Shown by `plugin inspect` / `list-middlewares`.
  const DESCRIPTION: &'static str = "";
  /// The step's `config:` block. `Default` so an absent block still binds.
  /// Use [`NoInput`](crate::NoInput) when the step reads no configuration.
  type Input: serde::de::DeserializeOwned + Default + schemars::JsonSchema;
  /// Published for later steps as `$(output:<step>:<field>)`. Use
  /// [`NoOutput`](crate::NoOutput) when the step publishes nothing.
  type Output: serde::Serialize + schemars::JsonSchema;
  /// Return the output or a failure message. Attach warnings with
  /// [`Context::add_warning`] before returning either outcome.
  fn execute(&self, ctx: &Context, input: Self::Input) -> Result<Self::Output, MiddlewareError>;
}

#[cfg(test)]
mod tests {
  use crate::prelude::*;
  use crate::testing::{MockHost, run};

  #[derive(serde::Deserialize, Default, schemars::JsonSchema)]
  #[serde(default)]
  struct GreetInput {
    name: String,
    times: i64,
  }

  #[derive(serde::Serialize, schemars::JsonSchema)]
  struct GreetOutput {
    count: i64,
  }

  #[derive(Default)]
  struct Greet;
  impl Middleware for Greet {
    const NAME: &'static str = "greet";
    const DESCRIPTION: &'static str = "greets";
    type Input = GreetInput;
    type Output = GreetOutput;
    fn execute(&self, ctx: &Context, input: Self::Input) -> Result<Self::Output, MiddlewareError> {
      ctx.log_info(&format!("hi {}", input.name));
      Ok(GreetOutput { count: input.times })
    }
  }

  #[test]
  fn input_derives_a_json_schema() {
    // Proves schemars is wired and a middleware `Input` is derivable; the
    // macro (Task 3) reuses exactly this to emit `middleware-info.input-schema`.
    let schema = serde_json::to_value(schemars::schema_for!(GreetInput)).unwrap();
    assert!(
      schema.pointer("/properties/name").is_some(),
      "schema must expose properties.name; got {schema}"
    );
  }

  #[test]
  fn run_drives_a_middleware_natively() {
    let host = MockHost::new();
    let ctx = Context::new(&host, "/w".into(), "s".into());
    // times arrives as a coerced string, proving the caller-side coercion path.
    let input: GreetInput = crate::config::from_json_value(r#"{"name":"ada","times":"3"}"#).unwrap();
    let w = run(&Greet, &ctx, input).into_wit();
    assert!(w.successful);
    assert_eq!(host.logs()[0].1, "hi ada");
    assert_eq!(w.output.iter().find(|(k, _)| k == "count").unwrap().1, "3");
  }

  #[test]
  fn result_propagates_errors() {
    #[derive(Default)]
    struct Probe;

    impl Middleware for Probe {
      const NAME: &'static str = "probe";
      type Input = String;
      type Output = NoOutput;

      fn execute(&self, ctx: &Context, path: Self::Input) -> Result<Self::Output, MiddlewareError> {
        ctx.log_warn("host only");
        ctx.add_warning("result only");
        match ctx.step_name() {
          "literal" => return Err("literal error".into()),
          "owned" => return Err(format!("cannot open {path}").into()),
          "config" => {
            from_json_value::<NoInput>("[]")?;
          }
          _ => {
            ctx.file_path(&path)?;
            let output = ctx.command("tool").run()?;
            if !output.success() {
              return Err(format!("tool exited {}", output.exit_code).into());
            }
          }
        }
        Ok(NoOutput {})
      }
    }

    let host = MockHost::new()
      .with_process_error("cannot start tool")
      .with_process_result(7, vec![])
      .with_process_result(0, vec![]);
    for (step, path, error, commands) in [
      ("literal", "file", Some("literal error"), 0),
      ("owned", "file", Some("cannot open file"), 0),
      ("config", "file", Some("config error: expected object, got []"), 0),
      ("process", "../file", Some("file path must not contain a parent segment"), 0),
      ("process", "file", Some("cannot start tool"), 1),
      ("process", "file", Some("tool exited 7"), 2),
      ("process", "file", None, 3),
    ] {
      let ctx = Context::new(&host, "/work".into(), step.into());
      let result = run(&Probe, &ctx, path.into());
      assert_eq!(result.is_success(), error.is_none());
      assert_eq!(result.error_message(), error);
      assert_eq!(result.warnings(), ["result only"]);
      assert!(ctx.take_warnings().is_empty());
      assert_eq!(host.recorded_commands().len(), commands);
    }
    assert_eq!(host.logs(), vec![(LogLevel::Warn, "host only".to_string()); 7]);
  }
}

use std::cell::Cell;

use moonlit_pdk::bindings::{Guest, ReleaseContext};
use moonlit_pdk::prelude::*;
use moonlit_pdk::testing::{MockHost, run};

thread_local! {
  static CALLS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Default)]
struct CheckResult;

impl Middleware for CheckResult {
  const NAME: &'static str = "check-result";
  type Input = NoInput;
  type Output = NoOutput;

  fn execute(&self, ctx: &Context, _input: Self::Input) -> Result<Self::Output, MiddlewareError> {
    CALLS.set(CALLS.get() + 1);
    if CALLS.get() == 2 {
      return Ok(NoOutput {});
    }
    ctx.add_warning("first");
    ctx.add_warning("second");
    match ctx.step_name() {
      "fail" => return Err("step failed".into()),
      "propagate" => {
        ctx.file_path("../file")?;
      }
      "success" => {}
      other => panic!("unexpected step {other}"),
    }
    Ok(NoOutput {})
  }
}

moonlit_plugin! {
    name: "results",
    middlewares: [CheckResult],
}

#[test]
fn result_dispatch_matches_guest() {
  let host = MockHost::new();
  let guest = |name: &str, step: &str, config: &str| {
    <MoonlitComponent as Guest>::execute(
      name.into(),
      ReleaseContext {
        working_directory: "/work".into(),
        step_name: step.into(),
      },
      config.into(),
    )
  };
  for (step, error) in [
    ("success", None),
    ("fail", Some("step failed")),
    ("propagate", Some("file path must not contain a parent segment")),
  ] {
    let ctx = Context::new(&host, "/work".into(), step.into());
    for generated in [false, true] {
      CALLS.set(0);
      let execute = || {
        if generated {
          guest("check-result", step, "{}")
        } else {
          ctx.add_warning("stale");
          run(&CheckResult, &ctx, NoInput {}).into_wit()
        }
      };
      let result = execute();
      assert_eq!(CALLS.get(), 1);
      assert_eq!(result.successful, error.is_none());
      assert_eq!(result.error_message.as_deref(), error);
      assert_eq!(result.warnings, ["first", "second"]);
      assert!(result.output.is_empty());

      let quiet = execute();
      assert_eq!(CALLS.get(), 2);
      assert!(quiet.successful);
      assert!(quiet.error_message.is_none());
      assert!(quiet.warnings.is_empty());
      assert!(quiet.output.is_empty());
    }
  }

  CALLS.set(0);
  for (name, config, error) in [
    (
      "check-result",
      "[]",
      "invalid input for `check-result`: config error: expected object, got []",
    ),
    ("missing", "{}", "unknown middleware: missing"),
  ] {
    let result = guest(name, "success", config);
    assert_eq!(CALLS.get(), 0);
    assert!(!result.successful);
    assert_eq!(result.error_message.as_deref(), Some(error));
    assert!(result.warnings.is_empty());
    assert!(result.output.is_empty());
  }
}

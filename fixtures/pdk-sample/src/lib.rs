//! Minimal plugin used by the engine integration tests.

use moonlit_pdk::prelude::*;

#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
struct EchoInput {
    /// How many times to echo.
    times: i64,
    /// A label included in the output.
    label: String,
}

/// Output published by `echo`. Field names are the runtime output keys, so they
/// stay snake_case (no camelCase rename) to match what downstream steps read.
#[derive(Serialize, schemars::JsonSchema)]
struct EchoOutput {
    /// Echoes the requested count.
    times: i64,
    /// Echoes the provided label.
    label: String,
    /// The step name this middleware ran under.
    step: String,
    /// The `plugin:name` config value the middleware observed.
    plugin_name: serde_json::Value,
}

#[derive(Default)]
struct Echo;

impl Middleware for Echo {
    const NAME: &'static str = "echo";
    const DESCRIPTION: &'static str = "echoes config and reads plugin:name";
    type Input = EchoInput;
    type Output = EchoOutput;
    fn execute(&self, ctx: &Context, input: Self::Input) -> MiddlewareResult<Self::Output> {
        ctx.log_info(&format!("echo in {}", ctx.working_dir()));
        ctx.progress("working");
        let seen = ctx
            .get_config("plugin:name")
            .unwrap_or(serde_json::Value::Null);
        MiddlewareResult::ok(EchoOutput {
            times: input.times,
            label: input.label,
            step: ctx.step_name().to_string(),
            plugin_name: seen,
        })
        .with_warning("sample warning")
    }
}

#[derive(Default)]
struct Fail;
impl Middleware for Fail {
    const NAME: &'static str = "fail";
    const DESCRIPTION: &'static str = "always fails";
    type Input = EchoInput;
    type Output = NoOutput;
    fn execute(&self, _ctx: &Context, _input: Self::Input) -> MiddlewareResult<Self::Output> {
        MiddlewareResult::failure("intentional failure")
    }
}

#[derive(Default)]
struct RunEcho;

/// Output published by `run-echo`: the captured exit code and stdout.
#[derive(Serialize, schemars::JsonSchema)]
struct RunEchoOutput {
    exit_code: i32,
    stdout: String,
}

impl Middleware for RunEcho {
    const NAME: &'static str = "run-echo";
    const DESCRIPTION: &'static str = "run `echo hello` and capture output";
    type Input = NoInput;
    type Output = RunEchoOutput;
    fn execute(&self, ctx: &Context, _input: Self::Input) -> MiddlewareResult<Self::Output> {
        match ctx.command("echo").arg("hello").run() {
            Ok(out) => MiddlewareResult::ok(RunEchoOutput {
                exit_code: out.exit_code,
                stdout: out.stdout(),
            }),
            Err(e) => MiddlewareResult::failure(e),
        }
    }
}

#[derive(Default)]
struct SpawnEcho;

/// Output published by `spawn-echo`: the joined streamed lines and exit code.
#[derive(Serialize, schemars::JsonSchema)]
struct SpawnEchoOutput {
    exit_code: i32,
    lines: String,
}

impl Middleware for SpawnEcho {
    const NAME: &'static str = "spawn-echo";
    const DESCRIPTION: &'static str = "spawn `echo hello` and stream lines";
    type Input = NoInput;
    type Output = SpawnEchoOutput;
    fn execute(&self, ctx: &Context, _input: Self::Input) -> MiddlewareResult<Self::Output> {
        match ctx.command("echo").arg("hello").spawn() {
            Ok(mut child) => {
                let mut lines = Vec::new();
                while let Some(c) = child.next_line() {
                    lines.push(c.text);
                }
                let code = child.wait();
                MiddlewareResult::ok(SpawnEchoOutput {
                    exit_code: code,
                    lines: lines.join(","),
                })
            }
            Err(e) => MiddlewareResult::failure(e),
        }
    }
}

#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
struct HttpGetInput {
    /// URL scheme, `http` or `https`.
    scheme: String,
    /// Host authority, e.g. `example.com`.
    authority: String,
    /// Request path, e.g. `/`.
    path: String,
}

/// Output published by `http-get` and `http-post`: the response status and body.
#[derive(Serialize, schemars::JsonSchema)]
struct HttpGetOutput {
    status: u16,
    body: String,
}

#[derive(Default)]
struct HttpGet;
impl Middleware for HttpGet {
    const NAME: &'static str = "http-get";
    const DESCRIPTION: &'static str = "GET a URL and return status + body";
    type Input = HttpGetInput;
    type Output = HttpGetOutput;
    fn execute(&self, ctx: &Context, input: Self::Input) -> MiddlewareResult<Self::Output> {
        let url = format!("{}://{}{}", input.scheme, input.authority, input.path);
        match ctx.http().get(url).send() {
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().unwrap_or_default();
                MiddlewareResult::ok(HttpGetOutput { status, body })
            }
            Err(e) => MiddlewareResult::failure(e),
        }
    }
}

#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", default)]
struct HttpPostInput {
    url: String,
    #[serde(default = "default_method")]
    method: String,
    size: Option<usize>,
    declared_length: Option<usize>,
    timeout_ms: Option<u64>,
}

fn default_method() -> String {
    "POST".to_string()
}

#[derive(Default)]
struct HttpPost;
impl Middleware for HttpPost {
    const NAME: &'static str = "http-post";
    const DESCRIPTION: &'static str =
        "Send a body with POST (default), GET or PATCH and return status + body";
    type Input = HttpPostInput;
    type Output = HttpGetOutput;
    fn execute(&self, ctx: &Context, input: Self::Input) -> MiddlewareResult<Self::Output> {
        let mut request = match input.method.as_str() {
            "POST" => ctx.http().post(input.url),
            "GET" => ctx.http().get(input.url),
            "PATCH" => ctx.http().patch(input.url),
            other => return MiddlewareResult::failure(format!("unsupported method: {other}")),
        };
        if let Some(size) = input.size {
            request = request.body_bytes((0..=250).cycle().take(size).collect());
        }
        if let Some(length) = input.declared_length {
            request = request.header("content-length", length.to_string());
        }
        if let Some(ms) = input.timeout_ms {
            request = request.timeout_ms(ms);
        }
        match request.send() {
            Ok(resp) => MiddlewareResult::ok(HttpGetOutput {
                status: resp.status(),
                body: resp.text().unwrap_or_default(),
            }),
            Err(e) => MiddlewareResult::failure(e),
        }
    }
}

#[derive(Deserialize, Default, schemars::JsonSchema)]
#[serde(default)]
struct ReadFileInput {
    path: String,
}

#[derive(Serialize, schemars::JsonSchema)]
struct ReadFileOutput {
    path: String,
    text: String,
    working_dir: String,
}

#[derive(Default)]
struct ReadFile;
impl Middleware for ReadFile {
    const NAME: &'static str = "read-file";
    const DESCRIPTION: &'static str = "read a text file in the plugin working directory";
    type Input = ReadFileInput;
    type Output = ReadFileOutput;
    fn execute(&self, ctx: &Context, input: Self::Input) -> MiddlewareResult<Self::Output> {
        let path = match ctx.file_path(&input.path) {
            Ok(path) => path,
            Err(error) => return MiddlewareResult::failure(error.to_string()),
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => MiddlewareResult::ok(ReadFileOutput {
                path: path.display().to_string(),
                text,
                working_dir: ctx.working_dir().to_string(),
            }),
            Err(error) => MiddlewareResult::failure(format!("cannot read {}: {error}", path.display())),
        }
    }
}

/// Output published by `read-env`: the observed `SAMPLE_ENV` value. The runtime
/// output key must stay `SAMPLE_ENV`, so the field is renamed on serialization.
#[derive(Serialize, schemars::JsonSchema)]
struct ReadEnvOutput {
    #[serde(rename = "SAMPLE_ENV")]
    sample_env: String,
}

#[derive(Default)]
struct ReadEnv;
impl Middleware for ReadEnv {
    const NAME: &'static str = "read-env";
    const DESCRIPTION: &'static str = "read SAMPLE_ENV from the environment";
    type Input = NoInput;
    type Output = ReadEnvOutput;
    fn execute(&self, ctx: &Context, _input: Self::Input) -> MiddlewareResult<Self::Output> {
        let val = ctx.env().var("SAMPLE_ENV").unwrap_or_default();
        MiddlewareResult::ok(ReadEnvOutput { sample_env: val })
    }
}

moonlit_plugin! {
    name: "pdk-sample",
    icon: "icon.png",
    middlewares: [Echo, Fail, RunEcho, SpawnEcho, HttpGet, HttpPost, ReadFile, ReadEnv],
}

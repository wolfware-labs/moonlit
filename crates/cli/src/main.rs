use clap::Parser;
use moonlit::cli::{Cli, Command};
use moonlit::commands::auth::{login, logout};
use moonlit::commands::{add, cache, doctor, plugin, run, search, update, validate, version};
use std::process::ExitCode;
use std::time::Duration;
use tokio::runtime::Runtime;

/// How long the process waits for what still runs once its command is done. A plugin that never yields holds its thread
/// for good. Zero would be too short: dropping the other tasks is what ends the programs that plugins started.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
  let args = Cli::parse();
  let runtime = Runtime::new().expect("the tokio runtime starts");
  let code = runtime.block_on(run_command(args));
  runtime.shutdown_timeout(SHUTDOWN_LIMIT);
  u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from)
}

async fn run_command(args: Cli) -> i32 {
  let output = args.output;
  let verbose = args.verbose;
  match args.command {
    None => {
      use clap::CommandFactory as _;
      let mut cmd = Cli::command();
      cmd.print_help().expect("writing help to stdout");
      println!();
      0
    }
    Some(Command::Version) => version::run(),
    Some(Command::Run(a)) => run::run(output, verbose, a).await,
    Some(Command::Validate(a)) => validate::run(output, verbose, a).await,
    Some(Command::Plugin(p)) => plugin::run(output, verbose, p).await,
    Some(Command::Login(a)) => login::run(a).await,
    Some(Command::Logout(a)) => logout::run(a).await,
    Some(Command::Cache(c)) => cache::run(output, &c),
    Some(Command::Search(a)) => search::run(output, a).await,
    Some(Command::Add(a)) => add::run(output, a).await,
    Some(Command::Update(a)) => update::run(output, a).await,
    Some(Command::Doctor(a)) => doctor::run(output, a).await,
  }
}

//! Entry point for the Overclock CLI, daemon and MCP server.

use std::error::Error;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

// `Parser` is a trait. Its `parse` method is callable only while the trait is in scope.
use clap::{Args, Parser, Subcommand};
use overclock_engine::daemon;
use overclock_protocol::endpoint::Directories;

// clap shows the first `///` line below as the description in `overclock --help`.
// `derive(Parser)` generates the argument parser from the struct at compile time.
// `version` adds `--version`, with the value from Cargo.toml.
// `arg_required_else_help` prints the help text when there are no arguments.
/// A local profiler for running .NET and Aspire applications.
#[derive(Debug, Parser)]
#[command(version, arg_required_else_help = true)]
struct Cli {
    /// The mode of the executable.
    #[command(subcommand)]
    command: Command,
}

/// The modes of the executable. clap shows each doc comment as the help text.
#[derive(Debug, Subcommand)]
enum Command {
    /// Run the engine in the foreground. Clients start it when they need it.
    Daemon(DaemonArgs),
}

/// The options of `overclock daemon`.
// With only one of the two, an engine would mix a private directory with one of the user.
#[derive(Debug, Args)]
struct DaemonArgs {
    /// The absolute path of the directory for the socket and the locks.
    #[arg(long, value_name = "DIR", requires = "data_dir")]
    runtime_dir: Option<PathBuf>,
    /// The absolute path of the directory for saved data.
    #[arg(long, value_name = "DIR", requires = "runtime_dir")]
    data_dir: Option<PathBuf>,
}

/// Parses the command line and runs the selected mode.
fn main() -> ExitCode {
    // `parse` exits the process itself for `--help`, `--version` and invalid arguments.
    let Command::Daemon(args) = Cli::parse().command;
    match run_daemon(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("overclock daemon: {}", describe(error.as_ref()));
            ExitCode::FAILURE
        }
    }
}

/// Runs the engine until it stops.
// `Box<dyn Error>` holds any error type, and `?` converts each one to it.
fn run_daemon(args: DaemonArgs) -> Result<(), Box<dyn Error>> {
    let directories = match (args.runtime_dir, args.data_dir) {
        (Some(runtime), Some(data)) => Directories::new(runtime, data)?,
        _ => Directories::from_environment()?,
    };
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(daemon::run(&directories));
    // A normal drop waits for work that blocks a thread, and that work can take forever.
    runtime.shutdown_background();
    Ok(result?)
}

/// Joins an error and its causes in one line.
fn describe(error: &dyn Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text = format!("{text}: {cause}");
        source = cause.source();
    }
    text
}

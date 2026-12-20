//! Entry point for the Overclock CLI, daemon and MCP server.

// `Parser` is a trait. Its `parse` method is callable only while the trait is in scope.
use clap::Parser;

// clap shows the first `///` line below as the description in `overclock --help`.
// `derive(Parser)` generates the argument parser from the struct at compile time.
// `version` adds `--version`, with the value from Cargo.toml.
// `arg_required_else_help` prints the help text when there are no arguments.
/// A local profiler for running .NET and Aspire applications.
#[derive(Debug, Parser)]
#[command(version, arg_required_else_help = true)]
struct Cli {}

/// Parses the command line. No subcommands exist yet.
fn main() {
    // `parse` exits the process itself for `--help`, `--version` and invalid arguments.
    // The returned `Cli` has no fields, so there is nothing to keep.
    Cli::parse();
}

//! Entry point for the Overclock CLI, daemon and MCP server.

use clap::Parser;

/// A local profiler for running .NET and Aspire applications.
#[derive(Debug, Parser)]
#[command(version, arg_required_else_help = true)]
struct Cli {}

fn main() {
    Cli::parse();
}

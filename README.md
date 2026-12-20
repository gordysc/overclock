<img src="assets/icon.svg" width="64" height="64" alt="">

# Overclock

A local profiler for running .NET and Aspire applications. Find a slow request, inspect the services it touches, then capture managed stacks and runtime events from the process that needs investigation. Local agents can inspect the same evidence through MCP.

**Status** — Architecture proposal. No application or MCP server ships yet.

- [Architecture and delivery plan](docs/architecture.md) covers the desktop, headless engine, process model, storage, and release gates.
- [Collection and diagnosis](docs/diagnostics.md) describes attachment, Aspire integration, measurements, and evidence quality.
- [MCP contract](docs/mcp.md) defines agent permissions, tools, example results, and failure handling.

# Overclock

A local .NET profiler: a headless Rust engine (`crates/`), a Tauri and React desktop (`apps/desktop/`) and a .NET collector (`collector/`).

## Rules

- Keep `crates/` headless: Tauri and webview dependencies belong in `apps/desktop/src-tauri` only. `scripts/check-headless.sh` enforces this.
- Commit the lockfile with its manifest. CI installs and builds in locked mode.
- Pin GitHub Actions to a full commit SHA, with the version in a trailing comment.
- Title pull requests as [Conventional Commits](CONTRIBUTING.md#commit-messages). The title becomes the squash commit on `master`.

## Read first

- Before you run, test or add a dependency to any part: [docs/development.md](docs/development.md). Plain `cargo` commands skip the desktop crate, so a green `cargo test` does not cover it.
- Before you change process ownership, IPC, storage or the repository layout: [docs/architecture.md](docs/architecture.md).
- Before you change attachment, measurements or findings: [docs/diagnostics.md](docs/diagnostics.md).
- Before you change MCP tools, grants or redaction: [docs/mcp.md](docs/mcp.md).
- When you work on an issue: meet its acceptance criteria, and check its **Blocked by** links before you start.

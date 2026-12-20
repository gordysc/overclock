# Overclock

A local .NET profiler: a headless Rust engine (`crates/`), a Tauri and React desktop (`apps/desktop/`) and a .NET collector (`collector/`).

## Rules

- Keep `crates/` headless: Tauri and webview dependencies belong in `apps/desktop/src-tauri` only. `scripts/check-headless.sh` enforces this.
- **Tests run in CI only.** Push the branch, open a pull request (a draft is enough) and read the result with `gh pr checks`. Never run tests locally, not even one: no `cargo test`, `dotnet test` or `pnpm test`. Run the format, lint and build checks locally before you push. The only exception is `regenerate_bindings`, which uses `cargo test` to write a file.
- Commit the lockfile with its manifest. CI installs and builds in locked mode.
- Pin GitHub Actions to a full commit SHA, with the version in a trailing comment.
- Title pull requests as [Conventional Commits](CONTRIBUTING.md#commit-messages). The title becomes the squash commit on `master`.

## Read first

- Before you run, check or add a dependency to any part: [docs/development.md](docs/development.md). Plain `cargo` commands skip the desktop crate, so a green `cargo clippy` does not cover it.
- Before you change process ownership, IPC, storage or the repository layout: [docs/architecture.md](docs/architecture.md).
- Before you change attachment, measurements or findings: [docs/diagnostics.md](docs/diagnostics.md).
- Before you change MCP tools, grants or redaction: [docs/mcp.md](docs/mcp.md).
- When you work on an issue: meet its acceptance criteria, and check its **Blocked by** links before you start.

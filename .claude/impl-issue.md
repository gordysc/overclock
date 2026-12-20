# impl-issue config

## Commands
- Full check (before the PR opens): every command in "Check a change" of `docs/development.md`
- Fast check (CI fixes; CI is the full gate): `cargo test --locked -p <crate> <filter>` + `cargo fmt --all --check` + `cargo clippy --locked --all-targets -- -D warnings`; `dotnet test --solution collector/Overclock.Collector.slnx`; `pnpm --dir apps/desktop typecheck`
- Polite prefix for heavy commands: `nice -n 19` (shared desktop)
- Benchmarks: none
- Reading CI: `gh pr checks <n>`
- CI rules: GitHub-hosted `ubuntu-24.04` runners; actions are pinned by commit SHA

## Agents
- Implementer: opus

## Standards
- Language skill for the implementer: `beautiful-rust:rust-best-practices` for Rust; none for C#
- Commit style: Conventional Commits
- Merge: squash

## Spec rules
`docs/architecture.md` and `docs/diagnostics.md` settle design questions. If the code departs from them, update the doc in the same PR.

## Out of scope
none

## Project lessons
- Plain `cargo` commands select the headless crates only. The desktop needs `-p overclock-desktop`.
- Commit lockfiles with their manifests. Run `dotnet restore collector` after a change to `Directory.Packages.props`.

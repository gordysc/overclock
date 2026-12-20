# Development

Overclock builds on Linux x64. The repository holds a Cargo workspace, a React frontend and a .NET solution.

## Prerequisites

| Tool | Pinned in | Install |
| --- | --- | --- |
| Rust | `rust-toolchain.toml` | [rustup](https://rustup.rs) installs the pinned version on the first `cargo` command. |
| Node.js 26 | `.node-version` | Any version manager that reads `.node-version`. |
| pnpm | `packageManager` in `apps/desktop/package.json` | [pnpm](https://pnpm.io/installation) switches to the pinned version. |
| .NET 11 SDK | `global.json` | [.NET downloads](https://dotnet.microsoft.com/download/dotnet/11.0). A later patch in the same feature band also works. |

The collector and its tests target only `net11.0`. Profiling targets must also run on .NET 11.

The headless engine needs a C compiler, because it builds SQLite and zstd from source. The desktop also needs the WebKitGTK development packages. The headless engine and the collector do not need WebKitGTK.

```sh
# Ubuntu 24.04
sudo apt-get install build-essential libwebkit2gtk-4.1-dev librsvg2-dev

# Arch Linux
sudo pacman -S --needed base-devel webkit2gtk-4.1 librsvg
```

## First build

```sh
git clone https://github.com/gordysc/overclock.git
cd overclock
cargo build --locked
dotnet build collector
pnpm --dir apps/desktop install --frozen-lockfile
```

The [Makefile](https://github.com/gordysc/overclock/blob/master/Makefile) has short names for the commands on this page. Run `make` to list them. `make dev/setup` runs the three build commands above.

## Run

| Part | Command | Make target |
| --- | --- | --- |
| Desktop with hot reload | `pnpm --dir apps/desktop tauri dev` | `make app/run` |
| Frontend in a browser | `pnpm --dir apps/desktop dev` | `make app/web` |
| Command line | `cargo run -- --version` | `make cli/run ARGS=--version` |
| Engine | `cargo run -- daemon` | `make cli/run ARGS=daemon` |
| Collector | `dotnet run --project collector/Overclock.Collector -- --version` | `make collector/run ARGS=--version` |

### Run the engine

`overclock daemon` runs the engine in the foreground and writes its log to standard error. It stops on Ctrl+C, on SIGTERM and after two minutes without a client. One engine runs for each runtime directory. A second one waits 10 seconds for the first one to finish, and then exits with an error.

The engine uses these directories. It creates an absent one with mode 0700, and refuses one that another user can open.

| Directory | Path | Content |
| --- | --- | --- |
| Runtime | `$XDG_RUNTIME_DIR/overclock`, or `/run/user/<uid>/overclock` | The socket, the two locks, the management secret and `engine.log`. Each run writes a new secret. |
| Data | `$XDG_DATA_HOME/overclock`, or `~/.local/share/overclock` | The writer lock. |

To keep a development engine apart from your own, give both directories as absolute paths. Use a short runtime path, because Linux limits the path of a socket to 107 bytes.

```sh
cargo run -- daemon --runtime-dir /tmp/overclock-dev/run --data-dir /tmp/overclock-dev/data
```

## Check a change

CI runs these commands on every pull request and on every push to `master`. `make check/all` runs all of them and builds the architecture site. `make check/help` lists a target for each part.

```sh
# Headless Rust
cargo fmt --all --check
scripts/check-headless.sh
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

# Desktop shell
cargo clippy --locked -p overclock-desktop --all-targets -- -D warnings
cargo test --locked -p overclock-desktop
pnpm --dir apps/desktop tauri build --debug --no-bundle -- --locked

# Rust dependencies
cargo deny --workspace --locked check

# Frontend
pnpm --dir apps/desktop check
pnpm --dir apps/desktop test

# Collector
dotnet build collector
dotnet test --solution collector/Overclock.Collector.slnx --output Detailed
```

The frontend uses [Vite+](https://viteplus.dev/guide/), which bundles Vite, Vitest, Oxlint and Oxfmt. `check` runs the format, lint and type checks together. To fix format and lint errors, run `pnpm --dir apps/desktop check --fix`. The install provides Vite+, so you do not need a global `vp`.

Cargo commands without `-p` or `--workspace` cover the headless crates only. `scripts/check-headless.sh` builds those crates and fails if their dependencies include Tauri or a webview.

The collector tests start their own .NET processes and attach to them. [Fixtures](https://github.com/gordysc/overclock/blob/master/fixtures/README.md) explains how to run the same check by hand.

The headless CI job has no .NET, so one engine test with the real collector is ignored by default. The CI job **Engine with collector** runs it with these commands. It attaches only to workloads that it starts. If .NET is not in the default location of the system, also set `DOTNET_ROOT`.

```sh
dotnet build collector
OVERCLOCK_COLLECTOR="$PWD/collector/Overclock.Collector/bin/Debug/net11.0/Overclock.Collector" \
  cargo test --locked -p overclock-engine --test real_collector -- --include-ignored
```

## Change the client schema

The desktop uses TypeScript types that come from `crates/protocol/src/client.rs`. After you change a type of the client schema, write the file again and commit it:

```sh
cargo test --locked -p overclock-protocol --lib -- --ignored regenerate_bindings
```

`cargo test --locked` fails when the committed file is not current. [Specta](https://github.com/specta-rs/specta) generates the file. `pnpm --dir apps/desktop check` makes sure that the types accept the messages in [`contracts/client`](../contracts/client/README.md). Import each new golden message in `client-bindings.typecheck.ts`.

## Connect to the engine

Every client uses `Client` in `crates/protocol/src/ipc.rs`. It connects to the engine of the user, and starts one if none runs:

```rust
let directories = Directories::from_environment()?;
let limit = Duration::from_secs(15);
let client =
    Client::connect_or_launch(&directories, &program, &Credential::Management, limit).await?;

let result = client.request(operation, timeout).await?;
let mut updates = client.subscribe::<State, Changes>(topic, timeout).await?;
while let Some(update) = updates.next().await? {
    // `Update::Gap` is the last one. Subscribe again after it.
}
```

- `program` is the absolute path of the `overclock` executable. Many processes can start at the same time, and all of them reach one engine. The engine stays when its client exits.
- An engine that a client starts writes its log to `engine.log` in the runtime directory. If it cannot start, the error has the end of this log.
- Clones of a `Client` share one connection, and many requests can wait at the same time. If you drop the future of a request, the client cancels the request. If you drop a `Subscription`, the updates stop.
- A subscription that is too slow gets a gap. It never delays a different one.
- After `ClientError::Closed`, connect again. If `Client::engine` then has a new value, the engine restarted and all live state is new.

## Add an operation

An operation is one request of a client that gets one response.

1. Add it to `Operation` and `OperationResult` in `crates/protocol/src/client.rs`, and document it in [`contracts/client`](../contracts/client/README.md) with golden messages. Then [write the TypeScript types again](#change-the-client-schema).
2. Decide who can use it, in `Caller::permits` in `crates/engine/src/daemon/access.rs`. Check the scope of a grant in the operation itself.
3. Add an arm to `Session::handle` in `crates/engine/src/daemon/session.rs`. Call `Session::start` with a future that does the work.

The engine does not compile until steps 2 and 3 are done. It drops the future when the client cancels the request or leaves, and at the deadline. Work that must continue after that, such as a capture, is a job: call `Jobs::accept` as the last step before the response. When the engine stops, a job has 5 seconds to finish. The `RequestContext` of the request has the caller and the jobs.

## Add a topic

A topic is live state that a client can subscribe to. The traits are in `crates/engine/src/daemon/topics.rs`.

1. Write the state as a type, and implement `TopicState` for it. `merge` joins changes that wait for a slow client. Keep only the last value of each key where you can, so that the client gets no gap.
2. Implement `Topic`. `permits` checks the scope of a grant. `open` finds the workspace and the target, calls `Feed::new` with the first state, and gives the `Publisher` to a job.
3. In that job, call `Publisher::publish` for each change. End the job when `Publisher::closed` returns or when its token is cancelled.
4. Register the topic in `product_topics` in `crates/engine/src/daemon.rs`.

The engine shares one feed between all subscribers of the same topic, workspace and target. It also does the limits, the 15 seconds of grace (for at most 64 feeds at a time) and the errors.

## Change a dependency

Commit the lockfile with the manifest. CI rejects a stale `Cargo.lock`, `pnpm-lock.yaml` or `packages.lock.json`. After you edit `collector/Directory.Packages.props`, run `dotnet restore collector` to update the NuGet lockfiles.

To upgrade Vite+, run its migrator in `apps/desktop` with the new version. It updates `vite-plus` and the matching `vite` alias in `pnpm-workspace.yaml` together. Dependabot skips both, because it can update one without the other.

```sh
pnpm dlx --package=vite-plus@<version> vp migrate --no-interactive --no-hooks --no-agent --no-editor
```

[cargo-deny](https://embarkstudios.github.io/cargo-deny/) checks the licenses, advisories and sources of Rust dependencies against `deny.toml`. Install it with `cargo install --locked cargo-deny`.

## Publish the architecture site

The [Architecture site workflow](../.github/workflows/docs.yml) builds documentation changes on pull requests. Pushes to `master` that change the docs, site icon or workflow deploy the [public site](https://gordysc.github.io/overclock/).

Publishing is opt-in, so a fork needs this setup. **A Pages site can be public even when the repository is private.** Check [plan eligibility and site visibility](https://docs.github.com/en/pages/getting-started-with-github-pages/about-github-pages) first.

1. Under **Settings → Pages**, select **GitHub Actions** as the source.
2. Under **Settings → Secrets and variables → Actions → Variables**, create a repository variable named `DOCS_PAGES_ENABLED` with the value `true`.
3. Run **Actions → Architecture site → Run workflow** on `master`. The deployment job reports the site URL.

Remove the variable to stop future deployments. To take down an existing site, unpublish it in Pages settings.

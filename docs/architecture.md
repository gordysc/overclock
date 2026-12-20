# Overclock architecture

**Proposed first release** · Local development on Linux x64 first, with Windows and macOS support designed into the process interfaces. Overclock targets only same-user CoreCLR applications running on .NET 11. All commands, budgets and interfaces below are proposed unless identified as tested.

## The investigation this should make easy

A developer starts an Aspire solution as usual. In Overclock they select the AppHost, reproduce a slow checkout and sort server routes by p95. A waterfall shows where time went across the gateway, orders service and database. They select the orders replica, record a short profile during another reproduction and inspect managed stacks, GC pauses and thread pool pressure. An agent can open the same time range, cite the same evidence and compare it with a capture after a fix.

For a standalone process, the developer can start directly at the process picker. No project edits or restart are required for supported runtime capture. Request history depends on an existing telemetry source. Overclock cannot recover stacks from before recording began.

**Decision** — Ship a Rust desktop and headless engine, plus an out-of-process .NET collector. Give the engine sole ownership of captures and saved evidence. The desktop and MCP are independent clients, so closing a window cannot interrupt an agent's investigation.

## Process map

```mermaid
flowchart TB
    UI["React workbench"] <-->|"typed commands and updates"| Shell["Tauri shell"]
    Agent["Local MCP client"] <-->|"stdio"| MCP["overclock mcp"]
    Shell <-->|"private IPC"| Engine["overclock daemon · Rust"]
    MCP <-->|"scoped IPC"| Engine
    CLI["overclock CLI"] <-->|"private IPC"| Engine
    Engine <-->|"fixed commands and JSON"| Aspire["Aspire CLI<br/>resources and spans"]
    Engine <-->|"supervised pipes"| Worker[".NET worker<br/>per attached process"]
    Worker <-->|"diagnostics IPC and EventPipe"| Target["Running CoreCLR application"]
    Engine --> Store[("SQLite catalog<br/>and profile blocks")]
    Engine --> Live["Bounded live buffers"]
```

Arrows represent communication. Application data flows from the target and Aspire through the engine to both readers. The target loads no Overclock code. No public listener, remote database, Docker dependency or model provider is required.

### What to borrow from OpenIDEA

The reference is [OpenIDEA at 80411cc](https://github.com/l0ng-ai/openidea/tree/80411cc6eae8923c0bf51ba68194baf975f8dc21). Its [Cargo workspace](https://github.com/l0ng-ai/openidea/blob/80411cc6eae8923c0bf51ba68194baf975f8dc21/Cargo.toml), [shell](https://github.com/l0ng-ai/openidea/blob/80411cc6eae8923c0bf51ba68194baf975f8dc21/src-tauri/Cargo.toml) and [frontend manifest](https://github.com/l0ng-ai/openidea/blob/80411cc6eae8923c0bf51ba68194baf975f8dc21/package.json) give a useful starting point.

| Area | Overclock choice | Reason |
| --- | --- | --- |
| Desktop | Tauri 2, Rust 2024, Tokio, Serde, tracing | Small native host, async pipes and process supervision. Keep heavy work outside the webview. |
| Workbench | React 19, TypeScript, Vite, Zustand, TanStack Virtual, resizable panels, Vitest | Linked time selections, keyboard navigation, virtualized tables and independent tool windows. Use Canvas for dense traces and flame graphs. |
| Typed desktop interface | Specta and tauri-specta, generated TypeScript checked in CI | One Rust definition for query results and shell commands. Keep native handles and full paths out of webview state. |
| Profiling | Self-contained .NET 11 worker using DiagnosticsClient and TraceEvent | Use the runtime's diagnostics implementation and symbol handling. Isolate high-volume decoding and collector failures. |
| Local persistence | SQLite via rusqlite with WAL, compressed immutable stack blocks via zstd | A single engine can own writes, range indexes and retention. Bulk samples bypass SQL row insertion. |
| Agents | Official Rust MCP SDK (rmcp) over stdio | Each client launches a small adapter. All clients share one engine and require no port configuration. |

OpenIDEA's [profiler](https://github.com/l0ng-ai/openidea/blob/80411cc6eae8923c0bf51ba68194baf975f8dc21/crates/ide-profiler/src/lib.rs) uses dotnet-trace and Speedscope for .NET, and its [live diagnostics](https://github.com/l0ng-ai/openidea/blob/80411cc6eae8923c0bf51ba68194baf975f8dc21/crates/ide-profiler/src/dotnet_diag.rs) use external tools. Keep the unified call tree idea. Direct EventPipe sessions give Overclock control over independent live monitoring, stop, rundown and loss reporting. Its [MCP module](https://github.com/l0ng-ai/openidea/blob/80411cc6eae8923c0bf51ba68194baf975f8dc21/crates/ide-mcp/src/lib.rs) separates transport from tools. Overclock follows that division with a headless owner and stdio only. There is no need for IDE automation or an agent inside the UI.

## Ownership and repository layout

Start with one Cargo workspace, one frontend and one .NET solution. These are proposed paths. Keep the engine modules in one crate until there is an independent consumer.

| Path | Interface and responsibility |
| --- | --- |
| `apps/desktop/src`, `apps/desktop/src-tauri` | Views, keyboard commands, native pickers and subscriptions. Forward typed requests to the engine. |
| `crates/overclock` | One executable with CLI, daemon and MCP modes. Dispatch only. |
| `crates/protocol` | Frames, IDs, units, version negotiation, sequences and decode checks that all schemas share. The private directories and lock files. The worker schema. Versioned client messages, pagination and errors. Shared IPC client. |
| `crates/engine/src/daemon` | Own the endpoint: locks, socket, credentials, connections, requests, jobs, live topics and the idle exit. |
| `crates/engine/src/targets` | Give each process an opaque target ID, resolve it and start the workers. Reconcile Aspire resources, CLR discovery and restart generations. |
| `crates/engine/src/capture` | Authorize and lease targets, supervise workers, enforce budgets, finish or recover recordings. |
| `crates/engine/src/evidence` | Accept sanitized batches, serve time ranges and immutable snapshots, control retention. Own SQLite and block formats. |
| `crates/engine/src/analysis` | Compute route summaries, trees, findings and comparisons from a bounded evidence snapshot. No process access. |
| `crates/mcp` | Register scoped tools, validate inputs and project engine results into bounded MCP output. |
| `collector/Overclock.Collector` | Discover runtimes, stream counters, record and decode EventPipe, resolve frames. No access to the catalog or grants. |
| `contracts`, `fixtures` | [Wire contract](https://github.com/gordysc/overclock/blob/master/contracts/README.md), worker message schemas, golden cross-language payloads, sanitized Aspire transcripts and [repeatable test workloads](https://github.com/gordysc/overclock/blob/master/fixtures/README.md). |

### Lifetime and interfaces

1. The first client tries the per-user engine endpoint. If absent, it takes a startup lock, rechecks and launches the packaged binary using an absolute path. The daemon owns a separate lifetime lock. It also owns a writer lock in the data directory, because two engines with different runtime directories can select the same data directory. A new daemon waits up to 10 seconds for the lifetime lock, since the previous one can still be finishing. Nobody deletes a lock file. Check endpoint ownership and liveness before removing stale sockets. Concurrent desktop and MCP launches must converge.
2. Use Unix domain sockets in a private runtime directory (0700, socket 0600) with peer UID checks. The runtime directory is `$XDG_RUNTIME_DIR/overclock`, or `/run/user/<uid>/overclock` when the variable gives no directory, because an MCP client can start the adapter without the environment of the login session. The data directory is `$XDG_DATA_HOME/overclock`, or `~/.local/share/overclock`. Create an absent directory with mode 0700. Refuse a directory that is a link, belongs to another user or lets other users in, and never repair it. On Windows use local named pipes with a current-user ACL and reject remote clients. Use a separate management credential for the local UI and CLI, and a scoped credential per agent grant. Store them in OS credential storage or owner-only files. Exchange protocol major/minor, engine instance ID and supported features before authenticating. Never infer privileges from a client-supplied role. Scope each connection in the daemon. See [MCP access](mcp.md).
3. Use length-prefixed UTF-8 JSON over local IPC, 32-bit little-endian length, 1 MiB maximum frame. Requests carry a request ID, operation, timeout and typed arguments. The timeout is relative and starts when the receiver has the frame, so the clocks of two processes do not need to agree. Replies carry the request ID and a result or stable error. Reject unknown major versions, negotiate optional fields and reject oversized frames before allocation. The [wire contract](https://github.com/gordysc/overclock/blob/master/contracts/README.md) gives the exact rules. Request cancellation releases query work. Capture lifetime uses explicit capture IDs.
4. Subscribe by workspace, selected target and topic. Send a full snapshot with a sequence, then coalesced deltas at most four times per second. The changes that wait for one subscriber have a limit of 128 KiB. Above it, a slow reader receives a gap marker, which ends its subscription. It subscribes again for a new snapshot. No unbounded per-client queues. A slow webview must never stall the runtime stream.
5. Worker stdin/stdout use a separate versioned framed protocol. Launch a short-lived worker for discovery and one long-lived worker per monitored target. Commands include Hello, Enumerate, Bind, Watch, Record, Stop and Shutdown. Events include Enumerated, Bound, Counters, Progress, Dictionary, SampleBlock, RuntimeEvents, Gap, Finished and Fault. Split blocks below the frame limit. Use integer offsets and dictionary IDs. Validate sequence, target generation and lengths on both sides. The [worker contract](https://github.com/gordysc/overclock/blob/master/contracts/worker/README.md) lists the messages that exist now, their rules and the fault codes. The engine starts a worker from an absolute path, without the inherited variables that let a tool or other code into a .NET runtime, and with diagnostics disabled. A missed deadline or a broken message ends the worker. Reserve stderr for scrubbed diagnostics. The engine reads it only to keep the pipe empty. A dedicated control reader and watchdog remain responsive during decoding. The worker runs one command at a time. The end of its input, or a shutdown, interrupts that command.
6. On UI disconnect, expire live watches after a 15-second reconnect grace period unless another client holds one. Finish accepted finite captures, even on MCP disconnect. Stop idle workers. When the daemon stops, it closes the connections and gives accepted work 5 seconds to save its state. Then it drops that work and releases its locks, before the 10 seconds of a new daemon end. Shut down the daemon after two idle minutes with no authenticated clients, live leases or pending writes. On daemon loss, worker EOF/parent watchdog closes its sessions and exits. Never terminate the application.

**Contracts** — The engine accepts typed requests for discovery, observation, capture, evidence queries and grant administration. Each handler checks the caller and workspace before resolving IDs. The desktop and MCP call the same analysis functions on the same revision. Bind a new agent recording to its grant as well as the workspace, so the initiating agent can read the result without making unrelated captures visible. Test that redaction can remove fields without changing measured weights.

**Concurrency** — A task per target serializes mutations. A single store writer batches transactions. Bound ingestion by bytes, use a separate bounded pool for indexing and analysis and cancel superseded queries. Default to four watched processes, one detailed capture per process and two machine-wide. Reject excess work with a retry hint. Record partial success when only some requested replicas attach.

## Workbench

- **Targets** — Group by AppHost, resource and replica, with an independent .NET process list. Show current PID, generation, telemetry availability and why attachment is unavailable. Monitoring and recording are separate actions.
- **Overview** — Route latency, request count, errors, CPU, allocation rate, GC pause intervals and thread pool queue share a time axis. Highlight missing intervals. A selected route filters spans. Process-wide data stays visibly labeled.
- **Trace** — Waterfall with local service lanes and dependency spans. Select a span to focus the matching replica and time range, with a badge for the strength of the match. Offer *Record next reproduction* if the profile is missing.
- **Profile** — Flame graph, caller/callee tree, hot methods, allocations and contention. Label the weight and denominator on every view. Switch between self and inclusive cost. Provide a searchable table equivalent, keyboard controls and optional local source navigation when matching symbols exist.
- **Compare** — Pin equal workloads, show sample counts, runtime/build differences and evidence links for regressions. Both desktop and MCP resolve the same saved finding IDs.
- **Activity** — Visible recording countdown, active agent grant, storage use, dropped data and stop/revoke actions. Separate monitoring overhead from target metrics.

Keep selection in one store keyed by workspace, run, target generation, time range and optional trace/span. Query visible rows and pixel-sized buckets. Cache immutable results by query plus snapshot revision. Draw dense layers in a web worker where supported, with a main-thread Canvas fallback. Bundle assets, disable remote navigation, apply a restrictive CSP and expose only allowlisted Tauri commands. Never render telemetry as HTML.

## Data model and persistence

The engine partitions everything by a user-created workspace ID. A workspace can contain many AppHost runs and standalone processes. Use opaque IDs, UTC timestamps for cross-source alignment and monotonic offsets for local duration. Store integer nanoseconds on disk. Use decimal strings for absolute nanoseconds over JSON and bounded integer microseconds for relative UI positions.

| Entity | Logical key and important fields |
| --- | --- |
| Run, resource, target | Workspace/run ID, resource instance, process generation, runtime, display name, start/end, match basis and capabilities. Keep service identity distinct from the ephemeral PID. |
| Capture and member | Capture ID, target ID, preset, actual start/end, state, settings, source versions, clock anchors, loss counts, reason and manifest revision. A capture can have multiple members. |
| Metric and interval | Target, metric ID, time bucket, value, unit and validity. Runtime intervals include kind, event ID, thread when available and start/end. |
| Span | Workspace, run, trace ID and span ID, parent, service/instance, target if verified, kind, normalized operation, status, timestamps, approved attributes. |
| Frame, stack and sample | Per-member module/build ID, method/token, optional source reference, interned parent stack plus frame, time delta, thread, stack ID, kind and weight. |
| Block and finding | Capture/member, time extent, codec version, checksum and byte length. Findings carry rule version, parameters, measured values, limitations and stable evidence references. |

Index by workspace and run first, then target/time, route/start, trace/parent and capture/member/block start. Store stack dictionaries and time-ordered blocks together in a capture directory with a small manifest. Keep lookup metadata, interval events, approved spans and metric buckets in SQLite. Load only intersecting blocks. Materialize hot aggregates lazily. A capture pins a sanitized copy of its relevant live context, including linked trace spans, so later eviction cannot change a saved result. Today it pins the live counters of each member. Linked spans follow with their ingestion.

The store keeps these entries in the data directory. Only the owner can open them, and the store refuses a link.

| Entry | Content |
| --- | --- |
| `catalog.db` | The SQLite catalog, with its write-ahead log beside it. |
| `backups/catalog-v<version>.db` | The catalog before a migration. |
| `staging/<workspace>/<capture>` | A capture that records, with the raw trace in `scratch`. |
| `captures/<workspace>/<capture>` | A finished capture: its blocks and `manifest-<revision>.json`. |
| `quarantine/<workspace>/<capture>` | Files that a recovery could not use. |

A block file is `<member>-<sequence>.block`. It names its capture and ends with a checksum, so it proves its own content without a manifest. A manifest also has a checksum of its content. The blocks are the truth. The rows in `block` and `metric` are an index that the commit writes from them. A counter without a value has no value in `metric`, never a zero.

**Commit protocol** — Allocate a staging directory and a recording row. Persist blocks to temporary files, flush, verify checksums and atomically rename on the same volume. Publish the manifest, move the directory to `captures`, then commit the final state and the indexes in one transaction. Readers see only committed revisions. Use versioned migrations with a backup and read-only mode for a newer catalog.

**Recovery** — The store runs it each time it opens, before it accepts a request. This is safe because only the owner of the writer lock can open the store. For each capture that still says `recording`:

1. If its manifest and all its blocks are correct, commit it as it is.
2. If not, keep the correct blocks and write a new manifest. The state is partial, and the end of each member is `interrupted`. The number of messages that the worker dropped is then unknown, not zero.
3. Move each broken block to `quarantine`, with the samples that use a lost dictionary. If nothing usable is left, the state is failed.

The recovery also removes scratch traces, temporary files and staging directories without a capture. It reports an entry that it does not know and does not change it. It gives the same result when it stops and runs again. A capture that it cannot recover keeps its state for the next start and does not stop the others. A newer catalog gets no recovery. Never reopen raw files supplied by an agent.

**Defaults to measure** — Keep ten minutes of live context in a 128 MiB total ring, evicting oldest data on either limit. A capture pins the counters from 60 seconds before its request to its end. Persist selected recordings only. Default to 2 GiB or seven days for unpinned captures. Evict oldest unpinned first, account for scratch space separately and refuse new recordings before a low-disk reserve of 1 GiB is crossed. The end of a capture and its recovery can use the reserve. A pin prevents automatic deletion. Explicit deletion removes blocks, derived caches and references. Use owner-only storage and platform disk encryption where available. Deletion is logical, with no guarantee of forensic erasure. Disable analytics, automatic uploads and remote symbol downloads.

## Build order and release gates

| Stage | Deliverable | Proof required |
| --- | --- | --- |
| 1 · Standalone vertical slice | Rust daemon, worker, CLI and minimal desktop picker. Watch counters, take a 15 s managed sample capture, reopen it and query hot paths via read-only MCP. | A known hot method appears with matching weights in CLI, desktop and MCP after the UI closes. Simulate target exit, denied diagnostics and an interrupted write. |
| 2 · Aspire | Discover AppHosts, resolve replicas, ingest existing dashboard spans and link a waterfall to a capture. | Run two AppHosts with identical service names, a watched restart and a container. Prove no cross-run joins. A delayed database fixture must point to the dependency, with no invented method attribution. |
| 3 · Diagnosis | GC, allocation and contention presets, evidence rules, comparison and opt-in MCP recording. | Known CPU, wait, parallel fan-out, allocation and lock cases. Assert both expected findings and false positives that must be absent. Test revocation, retry, overload and hostile telemetry. |
| 4 · Distribution | Bundle a matching worker per runtime identifier, lock Rust, JS and NuGet dependencies, test install, upgrade and uninstall. | Clean Linux machine with no global diagnostics tools. Add Windows and macOS only after native IPC, symbols, packaging and permission tests pass there. |

Use cargo tests for the engine, .NET tests for collector fixtures, shared contract transcripts, Vitest for selections and a real stdio MCP test client. Exercise the packaged binaries in CI, including concurrent clients, restart recovery, redaction canaries and a full disk. Never test attachment against unrelated developer processes.

**Performance gates are targets, not results.** Compare warmed fixed-rate workloads with collection off, watch only and each detailed preset, five paired runs each. Record host hardware, build, throughput, p95, target CPU, worker RSS, trace loss and indexing delay. Aim for under 3% median p95 increase while watching, under 10% during short managed sampling, first live point within 3 s and a cached summary under 250 ms on the reference machine. Publish overhead by preset. Disable automatic use of an expensive preset until the data supports it.

Defer kernel/native CPU profiling, heap dumps, arbitrary profiler injection, remote machines, continuous production collection and an embedded LLM. The first extension points are an explicit container diagnostics endpoint, a second span source and a platform CPU sampler. Keep each signal's meaning visible in the [diagnostics contract](diagnostics.md).

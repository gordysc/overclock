# Collection and diagnosis

[Architecture](architecture.md) · [Agent contract](mcp.md)

## What a developer can learn

| Available evidence | Questions Overclock can answer | Limits to display |
| --- | --- | --- |
| CoreCLR diagnostics only | Is the process busy, allocating rapidly, collecting often or accumulating queued work? Which managed stacks recur during a reproduction? | No guaranteed request names, distributed trace or precise per-method CPU time. |
| Aspire dashboard spans only | Which observed operations are slow? Which downstream calls overlap the delay? | Sampling, missing instrumentation and dashboard eviction can hide work. No managed stack visibility. |
| Both, with a verified instance match | What happened in that process while this request was slow? Did GC pauses or queue buildup overlap it? | Concurrent requests share the process. Time overlap alone cannot assign a stack to one request. |
| Neither | Which prerequisite failed and how to enable it? | Return a specific unavailable reason. Never substitute zeros. |

### Feasibility check performed during design

A temporary Linux x64 console probe launched a disposable child, waited for readiness, found its published PID, started one System.Runtime EventCounter session and overlaid a three-second sample profiler session with runtime events and rundown. It stopped and drained both streams, converted the trace via TraceLog and walked stacks for a known non-inlined method alternating spin and sleep. These were isolated development checks, independent of the proposed application.

| Collector → target | Counter events | Samples with stacks / samples | Stacks containing test method | Reported events lost |
| --- | ---: | ---: | ---: | ---: |
| .NET 11 → 11 | 108 | 5,699 / 5,699 | 2,848 | 0 |

Packages were Microsoft.Diagnostics.NETCore.Client 0.2.750501 and Microsoft.Diagnostics.Tracing.TraceEvent 4.0.2. The results cover only the .NET 11 collector and target combination. They do not establish performance, symbol coverage for real projects, Aspire interoperability or other OS support. The Aspire CLI 13.6.0 command options below were checked locally via help. Validate real JSON fixtures before committing to version support.

The [profiling fixtures](https://github.com/gordysc/overclock/blob/master/fixtures/README.md) repeat this check in CI and on a development machine.

## Attach to a running app

### Standalone .NET

Only .NET 11 CoreCLR targets are supported. Report `runtime_unsupported` for other runtimes before starting collection.

1. The discovery worker calls `DiagnosticsClient.GetPublishedProcesses()`. Intersect published PIDs with live OS processes whose real, effective and saved user are that of the worker. Exclude Overclock itself. Resolve minimal process metadata without retaining command lines or environment values. A manual PID selection and a bind follow the same checks. Probe at most 16 processes at once, each for at most 2 seconds, so one process that does not answer cannot hide the others.
2. Issue a random target ID bound to workspace, host boot identity, PID and OS start identity. Include a runtime instance cookie where available. Verify identity before and immediately after opening diagnostics IPC. On a race, close the session and discard data. No follow-by-PID. The same process keeps its ID in a workspace. A new start, boot or cookie gives a new ID and a higher generation, and the old ID fails with `target_exited`. An ID of another workspace is not found. The engine remembers 4,096 targets and drops the one that it did not see for the longest time. On Linux, the start identity is the start time in `/proc/<pid>/stat`. Connect only to the exact endpoint `$TMPDIR/dotnet-diagnostic-<pid>-<start>-socket` of the target, because any user can create a file with a similar name in a shared directory. Check the PID and the user of the peer before the first byte. The probe sends only `ProcessInfo2`, whose answer includes the command line. Skip those bytes and never convert them to text.
3. Watch only explicitly selected targets. A diagnostics endpoint can disappear, be disabled or be in a different namespace. Report `target_exited`, `diagnostics_disabled_or_unavailable`, `access_denied`, `target_excluded`, `runtime_unsupported` or `session_busy` as supported by evidence. Offer to recheck same-user access, runtime diagnostics settings and the shared temporary directory. Never elevate, resume a suspended runtime or change target settings.
4. On process exit seal partial evidence. A restarted process gets a new generation. A user may opt into following a verified Aspire resource for monitoring. Detailed capture and agent approval stay bound to the original generation.

The [.NET diagnostics client](https://learn.microsoft.com/en-us/dotnet/core/diagnostics/diagnostics-client-library) provides collection and [diagnostic ports](https://learn.microsoft.com/en-us/dotnet/core/diagnostics/diagnostic-port) explain the access model.

### Aspire

Aspire identifies the application topology. The dashboard supplies spans. The individual application runtimes supply profiles. Attaching just to the AppHost profiles its orchestration work.

For a trusted workspace, invoke a user-approved Aspire CLI binary directly with fixed argument arrays, an explicit working directory, `--non-interactive` and `--nologo`. Paths below come from trusted local selection. Never run project builds, shell strings or arbitrary resource commands during discovery.

```text
aspire ps --format Json
aspire describe --apphost <selected-project> --format Json
aspire describe --apphost <selected-project> --format Json --follow
aspire otel spans --apphost <selected-project> --format Json --follow
aspire otel spans --apphost <selected-project> --format Json --trace-id <validated-id>
```

- Probe installed capabilities. Use [ps](https://aspire.dev/reference/cli/commands/aspire-ps/) for AppHost selection and lifecycle, including follow mode if supported. Bind the selected project to an AppHost process generation. Require explicit selection on ambiguity. Stop ingestion if the selected run cannot be disambiguated.
- Read an initial [describe](https://aspire.dev/reference/cli/commands/aspire-describe/) snapshot, then reconcile follow updates by resource instance. Refresh after connection gaps and periodically to close races. Support snapshot polling with backoff if follow is absent. Parse known schemas by version, bound input sizes and drop unknown fields. Discard environment values, dashboard login URLs and arbitrary properties before logging or storage.
- A reported executable PID is a candidate. Aspire 17 documents launch metadata that older versions may omit. For direct launches verify the process identity and expected project. For `dotnet run` or `watch`, inspect same-user descendants and match the actual CLR process using the project output identity and observed instance metadata. Ambiguous matches require local selection. Never choose the first matching name. Keep independent replica IDs.
- Consume [dashboard spans](https://aspire.dev/reference/cli/commands/aspire-otel-spans/) once per selected AppHost. Follow supported structured streams, with bounded snapshot fallback where possible. On reconnect fetch a bounded overlap and deduplicate by run, trace ID and span ID. Record a gap if coverage cannot be recovered. Mark incomplete parents and late children. Freeze a capture after a configurable late-arrival grace period, initially 5 seconds. A manual refresh creates a new revision.
- If telemetry export is absent, API access fails or the CLI is incompatible, keep runtime profiling available. Preserve the existing dashboard exporter. A later opt-in adapter can accept OTLP from a configured collector fan-out for standalone apps. It must have separate authentication and an explicit enable switch. No default OTLP listener.
- Containers and non-.NET dependencies remain visible through topology and spans. Never interpret an in-container PID as a host PID. Later support an explicitly shared diagnostic socket or a helper in the correct namespace, with user-configured access. See [Microsoft's container guidance](https://learn.microsoft.com/en-us/dotnet/core/diagnostics/diagnostics-in-containers). No automatic mounts or Docker control.

### Capture lifecycle

```text
requested → authorizing → binding → recording → draining → indexing → ready
               ↓             ↓           ↓           ↓          ↓
             denied        failed     partial     partial    partial
```

Track each member separately. A capture is ready when all requested members finish cleanly, partial when at least one usable range survives a failure or known loss, and failed when none survives. Samples or pinned live counters are a usable range. A normal early stop finalizes the available interval. A denied request creates an audit entry only. Stop is idempotent. Expose actual start/stop boundaries per member, because recording across replicas is never exactly simultaneous.

Each capture pins the live counters of its members from 60 seconds before the request to the end of the recording. The engine and the worker must read the same monotonic clock, which is `CLOCK_MONOTONIC` on Linux, because this range compares the two. The manifest has the requested range and each part of it without counters. Such a part is missing data, not a quiet process. A full disk can lose counters or samples, but it does not stop the capture. Lost data makes the capture partial. When the engine stops during a recording, the next start keeps the verified blocks and marks the end as interrupted.

| Mode | Signal and proposed defaults | Output |
| --- | --- | --- |
| Watch | System.Runtime EventCounters every 1 s, optional supported ASP.NET Core counters. Compute process CPU from OS process CPU-time deltas over monotonic elapsed time. | CPU in core equivalents, working set, allocation rate, heap, GC counts, queue, thread count, completed work and exception rate. Preserve original units and validity. |
| Managed samples | Microsoft-DotNETCore-SampleProfiler with CLR metadata, JIT, loader and runtime events, rundown enabled. Default 15 s, desktop cap 60 s. | Thread samples, flame graph, call tree, unresolved frame share and time histogram. |
| GC and allocations | CLR GC, suspension/restart and sampled allocation events with stacks where supported. Default 10 s, cap 30 s. | Pause intervals, collection generations, heap changes, estimated allocation by type and site. No retained-object or leak claim. |
| Contention | CLR contention start/stop, threading and thread pool events where supported. Default 15 s, cap 30 s. | Matched waits, incomplete pairs, blocked thread time and stacks where available. Excludes many asynchronous waits. |

Version the keyword masks, levels, required event names and runtime compatibility in tested preset manifests. Agents select presets only. Normalize [counter](https://learn.microsoft.com/en-us/dotnet/core/diagnostics/available-counters) increments over the actual interval, preserve gauges, reject deltas across resets and avoid double-counting equivalent Meter and EventCounter series. Watch has its own small session. If a second session is unavailable, explain the conflict and offer a monitored gap. Never stop another tool's session.

**Detailed recording path**

1. Reserve disk and an exclusive detailed lease. Start streaming immediately into a private scratch file, independently of counter processing. Initial settings are 8 MiB runtime buffer for watch, 32 MiB for samples and 256 MiB raw limit per capture member. Treat these as tuning inputs. Stop early near the cap, reserving space for rundown and indexing. If the hard cap is hit, mark truncation.
2. At timeout, manual stop or revocation, request session stop while continuing to drain. Allow a separate bounded rundown deadline, initially 15 s. Rundown supplies method metadata. Exclude its tail from measured workload. Stop only the worker on a hung collection. Mark lost events, corrupt tails and unresolved frames. For an unreadable trace retain usable counter context and report the decoding failure.
3. Convert completed nettrace files with TraceEvent's [TraceLog path](https://github.com/microsoft/perfview/blob/main/src/PerfView/UserCommands.cs). Intern stacks and emit normalized batches. Resolve managed names from runtime metadata first. Match local portable PDBs by debug identity and use module version, method token and IL mapping where available. Show file and line only on a verified match. Optimized, inlined, dynamic and async frames may be approximate. Keep unknown nodes and the original frame identity.
4. Remove raw nettrace and ETLX scratch files after success or failure and scavenge abandoned directories at startup. Raw traces can contain sensitive payloads. Any future raw export must be user initiated and separate from sanitized sharing. Return aggregate progress during recording, then publish symbolized views after indexing.

## Analysis rules

**Time alignment.** Each worker records paired monotonic and UTC anchors before and after collection. Convert event times using trace session timing, preserve the original clock domain and estimate uncertainty from acquisition latency and drift. Store half-open ranges. Discontinuities split the range. Reject fine-grained joins when uncertainty exceeds the selected interval. Never order machines by ingest time.

**Trace identity.** Use parent/child IDs for causal edges within a run. Use instance identity mapped to a verified target generation for process context. Service-only matches stay at service scope. A time-window match is labeled contextual even if just one request was observed. Exact attribution needs a propagated activity identity on the measured event. Async continuations move between threads. A thread ID alone is insufficient.

**Latency.** Group completed server spans by service, method and route template. Exclude client copies and label counts as observed requests. Show errors and sample count. Compute nearest-rank percentiles from durations, never average percentiles. Flag p95 below 20 and p99 below 100 observations as unstable. For a parent interval, clip direct children to the parent and take the union. Subtract this union to get uncovered time. Preserve overlapping branches in the waterfall. Uncovered time can include uninstrumented I/O, scheduling or computation. It is not CPU time. Avoid claiming a unique critical path when await relationships are unknown.

**Managed stacks.** Count one weight per sample. Self weight belongs to the leaf, inclusive weight to its ancestors. For flat method ranking count a recursive method once per sample. Show per-thread filters, unknowns and denominator. Keep wait stacks discoverable. [Microsoft documents](https://learn.microsoft.com/en-us/dotnet/core/diagnostics/dotnet-trace) that managed thread sampling also sees waiting threads. Compute process CPU separately, where 1.0 core means one full core over the interval. Reserve per-method CPU labels for future validated OS sampling. [EventPipe scope](https://learn.microsoft.com/en-us/dotnet/core/diagnostics/eventpipe) also limits native visibility.

**Findings.** Each rule returns an observation, scope, measured values, evidence IDs, confidence basis, missing data and a next measurement. Start with deterministic rules. A model is optional at the client.

| Observation | Required evidence | Guard against overclaiming |
| --- | --- | --- |
| Downstream latency | Slow server requests repeatedly have a large share covered by a dependency span. Compare against fast requests for the same route. | A database client span can include network or pool delay. Report client time. |
| CPU pressure | Sustained process core use relative to known capacity, plus repeated managed paths during that window. | If capacity is unknown report core use. Suggest an OS CPU capture before assigning cost to a method. |
| GC interference | Union of verified stop-the-world pauses overlaps slow requests. Show overlap and allocation trend. | Background GC duration is not pause duration. Missing pairs reduce coverage. |
| Thread pool pressure | Queue grows over several intervals, completed work stalls and thread count changes. Check CPU and matched waits. | A burst alone is insufficient for a starvation claim. |
| Lock contention | Repeated paired waits for the same site, with count, p95 and summed blocked thread time. | Concurrent waits can exceed elapsed time. Unmatched events stay separate. |

**Comparison.** Match operation templates, service identity, preset, filters, warmup and traffic mix. Record build, runtime, configuration and sample volume. Show absolute and relative deltas with both denominators. Compare stack shares in percentage points and normalize allocations per request only with reliable counts. Flag incompatible dimensions. Reject zero-baseline ratios. For sparse, lossy or sampled cohorts show descriptive changes without declaring a regression.

**Worked example with synthetic data.** A 900 ms checkout has a database client span at 100–740 ms and a parallel cache call at 120–220 ms. Coverage is 640 ms, leaving 260 ms uncovered. The database call occupies 71% of this request. An overlapping worker stack in JSON serialization is a lead for a separate reproduction. The first action is to compare database client duration against fast checkouts and inspect database-side timing. The graph does not establish that serialization delayed this request.

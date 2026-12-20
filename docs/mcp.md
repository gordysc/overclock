# Local MCP contract

[Architecture](architecture.md) · [Evidence semantics](diagnostics.md)

Agents should be able to answer “where did checkout spend its time?” without moving raw traces into a model context. The daemon performs filtering, aggregation and diagnosis. MCP exposes small structured results with evidence that a developer can reopen in the workbench.

## Installation and trust

Use [rmcp](https://github.com/modelcontextprotocol/rust-sdk) with the [stdio transport](https://modelcontextprotocol.io/specification/latest/basic/transports) and negotiated [tool schemas](https://modelcontextprotocol.io/specification/latest/server/tools). The following is an illustrative client configuration for the proposed binary. The app generates the appropriate absolute path and grant ID when the developer enables an agent.

```json
{
  "mcpServers": {
    "overclock": {
      "command": "/absolute/path/to/overclock",
      "args": ["mcp", "--grant", "grant_shop_reader"]
    }
  }
}
```

1. The developer selects a workspace and which saved captures, live targets or monitored runs to share. The desktop or interactive CLI creates a named grant, read-only by default. Without a grant the adapter exposes no application data. Grant IDs select local records. Keep secrets in owner-protected storage, outside project files, arguments and tool output.
2. The client launches an adapter per stdio connection. Reserve stdout for MCP framing, stderr for sanitized operational messages. Start or reconnect to the daemon. Negotiate supported MCP features using the SDK. An MCP connection cannot create grants, widen scope or request a privileged transport.
3. Bind the IPC connection to a server-resolved grant. Authenticate the adapter with a grant-specific credential. Enforce scope again inside every daemon operation, including nested evidence lookups, cached results and cursors. Ignore client-reported identity for authorization. Return the same error for missing and out-of-scope IDs.
4. By default a reader sees selected saved evidence and existing monitored data only. Listing does not attach, spawn Aspire commands, enable providers or expose unrelated OS processes. The user can separately enable bounded capture for selected target generations, presets and time. Default to a desktop prompt per request. A preapproved, expiring lease allows headless collection. Each approved capture explicitly includes read access to its result for the grant lifetime. No active approver and no lease means deny.
5. An agent can stop only recordings owned by its grant. The local user can stop any recording. Revocation denies subsequent reads, invalidates cursors, cancels pending approvals and stops grant-owned captures. Disconnect alone permits an accepted bounded recording to finish. Surface the recording and owner in the desktop activity view.

**Trust limit** — These controls constrain tool use. An unrestricted same-account process with shell and filesystem access may also be able to read local files or attach through .NET directly. Isolate untrusted agents at the OS level. A local server cannot keep results local after a client forwards them to a hosted model. Show the shared fields to the developer before granting access.

## Tools

All operations inherit workspace and permission scope from the connection. Use opaque IDs. A range is an inclusive UTC start and exclusive UTC end in RFC 3339. A source is either a saved capture and revision or a shared live run with a bounded range. Resolve relative live times once to a snapshot for consistent drill-down. Every query accepts only its documented filters.

| Tool | Key input | Structured result |
| --- | --- | --- |
| `list_targets` | Optional run ID | Shared resources, generation IDs, monitoring state, capabilities, match quality and accessible live range. |
| `list_captures` | Optional target, state, cursor | Capture IDs, revisions, presets, member windows, states, quality and expiration. |
| `get_overview` | Source, optional target | Ranked server routes, request counts and percentiles, process summaries, coverage and evidence IDs. |
| `get_metrics` | Source, target, metric enum list, bucket count | Time buckets with units, gaps and min/mean/max or counter totals as appropriate. |
| `find_traces` | Source, operation ID, optional minimum duration, error flag | Slow observed requests, trace references, durations and span coverage. |
| `get_trace` | Source, trace reference, optional subtree root | Sanitized waterfall rows, parent links, overlap, uncovered time and target match basis. |
| `get_hotspots` | Source, target, weight kind, self/inclusive, optional thread or stack root | Ranked frames, weighted counts, denominator, unknown share and expandable stack references. |
| `diagnose` | Source, optional operation or target | Ranked observations, measurements, limitations, references and next checks. No agent model runs in the daemon. |
| `get_evidence` | Source and evidence ID | Bounded underlying span, interval, stack path or metric excerpt with provenance and UI locator. |
| `compare_captures` | Baseline and candidate sources, matched operation or target pair | Comparable dimensions, observed deltas, workload mismatches and confidence limits. |
| `get_capture` | Capture ID | Member progress, deadline, final revision or failure and retry guidance. |
| `start_capture` | One target generation, preset, seconds, idempotency key | Accepted capture ID and deadline, pending approval ID or typed denial. Requires capture permission. |
| `stop_capture` | Grant-owned capture ID | Idempotent stop request and current state. Requires capture permission. |

Expose only tools allowed by the grant. Advertise read-only hints on queries, provide closed input schemas and output schemas and return structured content plus a concise text summary for clients that need it. MCP annotations describe behavior. The daemon enforces it. No generic query language, file reader, process launcher, provider strings, heap dumps or raw event download.

**Recording protocol** — Allow managed samples, GC allocations or contention for 5–30 s within preset limits. Scope idempotency to grant and key for 15 minutes. Same payload returns the existing job, changed payload returns a conflict. Pending approval expires after 60 s. Retry the identical start call to retrieve the decision. Revalidate target identity, policy and quotas at execution. Only one active capture per grant, at most three starts per five minutes, with engine limits taking precedence. Start is asynchronous. Poll status using the supplied retry interval. Cancellation of a tool call abandons the reply only.

**Response budget** — Default 10 rows, maximum 50, up to 120 metric buckets, 32 KiB encoded result per call and a 5 s query deadline. Truncate at a row boundary and include a next cursor. A cursor is a random server-side handle bound to grant, query, revision and expiry. Limit live snapshots to bounded pinned data for 60 seconds. Return `snapshot_expired` on eviction. A caller may narrow the range and retry. Never silently move a cursor to a newer window.

## Example investigation

A reader calls `list_captures`, selects `cap_shop_42` and calls `get_overview`. It uses `find_traces` and `get_trace` for the long tail. The following abbreviated structured result of `diagnose` uses the synthetic checkout example.

```json
{
  "source": { "captureId": "cap_shop_42", "revision": 1 },
  "window": { "start": "2026-10-05T14:20:00Z", "end": "2026-10-05T14:20:15Z" },
  "quality": { "runtimeEventsLost": 0, "spanCoverage": "unknown", "observedRequests": 1 },
  "findings": [
    {
      "id": "f_7",
      "rule": "dependency_overlap_v1",
      "scope": "single_request",
      "observation": "The database client span covered 640 ms of a 900 ms checkout.",
      "measurements": { "requestMs": 900, "databaseClientMs": 640, "uncoveredMs": 260 },
      "basis": "direct_child_span",
      "evidenceIds": ["ev_checkout", "ev_db", "ev_cache"],
      "limitations": ["One observed request", "Database client time includes transport"],
      "nextCheck": "Compare database client durations for fast and slow checkouts."
    }
  ],
  "nextCursor": null
}
```

A follow-up `get_evidence` on `ev_db` returns the sanitized interval and a locator comprising capture, revision, view and selection ID. A developer can paste the locator into the workbench. If stacks are missing, a reader reports that gap. A granted recorder can use the following arguments for the next reproduction.

```json
{
  "targetId": "target_orders_gen7",
  "preset": "managed_samples",
  "seconds": 15,
  "idempotencyKey": "checkout-repro-03"
}
```

Wait until `get_capture` reports recording before triggering the workload through the developer's existing workflow. After indexing use `get_hotspots` and `diagnose`. Compare equivalent before/after captures. A new recording can only explain future work.

## Error, privacy and test contract

- Use protocol errors for malformed MCP requests and unknown tools. Use tool errors with `isError`, a stable code, safe message, retryability and optional retry delay for domain failures. Examples include `not_found`, `approval_required`, `target_changed`, `session_busy`, `budget_exceeded`, `signal_unavailable` and `snapshot_expired`. Partial data is a successful result with quality flags. Unknown loss counts are null.
- Apply an allowlist when ingesting, then a stricter projection for agents. Default fields are service aliases, route templates, status, duration, runtime series, managed method names and opaque references. Offer a names-hidden mode. Strip raw URLs, query strings, SQL, headers, exception bodies, log messages, environment, full paths and user identifiers. If no safe route template exists use an unknown bucket. Untrusted strings remain bounded data, never instructions, markup or command arguments.
- Keep a seven-day local audit of grant, tool, target/capture IDs, time, decision, duration and response size. Never log payloads, credentials or raw subprocess stderr. Clear associated audit references when deleting a workspace.
- Run a real stdio client against a seeded engine. Check identical weights across desktop and MCP, no writes under reader grants, cross-workspace ID and cursor rejection, no secret canaries in responses or diagnostics, oversized input rejection, prompt-injection strings treated as data, retry deduplication, no capture after restart or expired approval, and recovery when a client exits mid-recording.

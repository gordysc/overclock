# Security policy

## Report a vulnerability

[Report it privately on GitHub](https://github.com/gordysc/overclock/security/advisories/new). Do not open a public issue.

Include the affected commit, the steps to reproduce, and what an attacker gains. Remove secrets and private data from logs, traces and captures before you attach them.

## Supported versions

Overclock has no releases yet. Fixes go to `master`.

## Scope

Overclock is designed to attach to running processes and to share captured evidence with local agents. These reports are the most useful:

- Reading or recording a process that the user did not authorize.
- An MCP client that exceeds its grant.
- Secrets or payloads that reach storage, logs or an agent without redaction.
- Captured telemetry that runs code or changes what an agent may do.

The [MCP contract](docs/mcp.md) and the [collection guide](docs/diagnostics.md) define the intended limits.

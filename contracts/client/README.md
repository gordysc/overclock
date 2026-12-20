# Client schema

This schema connects a client (the desktop, the CLI or the MCP adapter) to the engine. Frames, values, versions and timeouts obey the [wire contract](../README.md). The Rust types are in `crates/protocol/src/client.rs`.

| Path | Content |
| --- | --- |
| `requests`, `responses`, `updates` | Golden messages. Each one decodes, and encodes to the same JSON value. |
| `tolerated` | Messages that decode, but that Overclock does not write. |
| `rejected/<category>` | Messages that a decoder refuses for the reason in the directory name. |

In `tolerated` and `rejected`, the first word of the file name is `request`, `response` or `update`.

## Messages

Each message has the header `"schema": "client"` and `"major": 1`.

| Message | Direction | Fields |
| --- | --- | --- |
| Request | Client to engine | `request_id`, `timeout_ms`, `operation` |
| Response | Engine to client | `request_id`, and either `result` or `error` |
| Update | Engine to client | `subscription_id`, `sequence`, `update` |

The `operation`, `result` and `update` objects have a `type` field. A message from the engine is an update if it has a `subscription_id`. Otherwise it is a response.

A response with both a `result` and an `error` is not valid. A response with neither is not valid.

## Operations

| Type | Request | Result |
| --- | --- | --- |
| `hello` | The `version` and the `features` of the client. It is the first request. | The `engine_instance_id` and the `capabilities` of the engine. A restarted engine has a new instance ID. |
| `cancel` | The `request_id` of the request to cancel. | No fields. A request that already ended is not an error. |

The cancelled request still gets one response: the `cancelled` error, or its usual response if it ended first. A cancellation never stops a capture.

Authentication and subscriptions belong to [#4](https://github.com/gordysc/overclock/issues/4), targets to [#5](https://github.com/gordysc/overclock/issues/5) and evidence to [#9](https://github.com/gordysc/overclock/issues/9).

## Updates

| Type | Field | Meaning |
| --- | --- | --- |
| `snapshot` | `state` | The full state. It replaces the state that the client has. |
| `delta` | `changes` | The changes since the previous update. |
| `gap` | None | The engine dropped updates for a slow client. Fetch the state again. |

Each subscription has its own sequence. The first update has sequence 1, and each update that the engine sends adds 1. A gap marker thus has the next sequence, not a range of dropped updates. If a sequence is missing, also fetch the state again.

Each topic defines its `state` and its `changes`. The `rows` in the golden updates are an example for the tests only.

## Errors

An error has a `code`, a `message` for a person, and an optional `retry_after_ms` from 1 to 600,000. Programs use the `code` and never the `message`.

| Code | Meaning |
| --- | --- |
| `incompatible_version` | The engine cannot read the major version of the client. |
| `unknown_operation` | The engine does not know the operation. |
| `invalid_request` | The request is not valid. |
| `deadline_exceeded` | The timeout of the request ended first. |
| `cancelled` | The client cancelled the request. |
| `overloaded` | The engine has too much work. Send the request again after `retry_after_ms`. |
| `unauthorized` | The client does not have the permission. |
| `not_found` | The engine does not have the object that the request names. |
| `internal` | The engine has a defect. |

A client must accept a code that it does not know, because a later minor version can add one. These codes are separate from the fault codes of a worker.

## TypeScript

`apps/desktop/src/features/shared/protocol/client-bindings.ts` has these messages without the header, because the desktop shell reads the frames. [Development](../../docs/development.md#change-the-client-schema) tells how to regenerate the file.

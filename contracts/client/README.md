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
| `hello` | The `version` and the `features` of the client. | The `engine_instance_id` and the `capabilities` of the engine. A restarted engine has a new instance ID. |
| `authenticate` | The `secret` of a credential. Also its `grant_id`, if the credential belongs to a grant. | No fields. |
| `subscribe` | The `topic` and the `workspace_id`. Also a `target_id`, if the topic is about one target. | The `subscription_id`. |
| `unsubscribe` | The `subscription_id`. | No fields. An unknown subscription, or one that already ended, is not an error. |
| `cancel` | The `request_id` of the request to cancel. | No fields. A request that already ended is not an error. |

The cancelled request still gets one response: the `cancelled` error, or its usual response if it ended first. A cancellation never stops a capture.

Targets belong to [#5](https://github.com/gordysc/overclock/issues/5) and evidence to [#9](https://github.com/gordysc/overclock/issues/9).

### Connection order

1. The client sends `hello` and waits for the result.
2. The client sends `authenticate` and waits for the result.
3. The client sends all other requests, in any order.

The client sends `hello` and `authenticate` one time each. It has 5 seconds for both, from the moment it connects. After that time, the engine closes the connection without an answer.

The engine answers a request that breaks the order with an error, and then closes the connection:

| Request | Code |
| --- | --- |
| `hello` or `authenticate` at the wrong time | `invalid_request` |
| A different operation before authentication | `unauthorized` |

Each other error before authentication also closes the connection. After authentication, the connection goes on after an error, if the message had a valid request ID. Otherwise the engine closes it without an answer.

The engine answers the requests of one connection at the same time, so a later request can get its response first. At most 32 requests of a connection can be in flight. A request is in flight until the engine wrote its response. The next one gets `overloaded`. A request with the ID of a request that is in flight gets `invalid_request`, and the first one goes on. Thus two responses can have this ID.

The engine closes a connection without an answer in two more cases: 32 clients are already connected, or the engine stops. In the second case, connect again and start with `hello`.

### Credentials

A secret is 32 random bytes, written as 64 characters from `0-9` and `a-f`. Never put a secret in a log, an error, a process argument or an environment variable.

There are two kinds of credential:

- The management credential, for the desktop and the CLI of the local user. The client sends no `grant_id`. Each run of the engine writes a new secret to `management.secret` in its runtime directory, before it listens. Read the file again after each connect.
- The credential of one grant, for an agent. The client sends the `grant_id`.

The client does not state a role. The engine derives the access from the credential that the secret matches, and that access stays the same for the connection.

If the credential is not valid, the engine answers `unauthorized` and closes the connection. The error is the same for a wrong secret and for an unknown grant.

## Updates

| Type | Field | Meaning |
| --- | --- | --- |
| `snapshot` | `state` | The full state. It replaces the state that the client has. |
| `delta` | `changes` | The changes since the previous update. |
| `gap` | None | The engine cannot send every update, for example because the client is slow. This is the last update. |

A topic name has 1 to 64 characters from `a-z`, `0-9` and `_`. If the topic, the workspace or the target is unknown, the engine answers `subscribe` with `not_found`. The error is the same for one that exists but is outside the access of the client.

A connection can have 16 subscriptions, and each one counts from its `subscribe`. The next one gets `overloaded` until one ends.

The response to `subscribe` always comes before the first update. The first update is a snapshot, or a gap if the engine cannot send the state.

Each subscription has its own sequence. The first update has sequence 1, and each update that the engine sends adds 1. A gap marker thus has the next sequence, not a range of dropped updates.

**A gap ends the subscription.** It is the last update with that subscription ID. To continue, subscribe again. The new subscription has a new ID and starts at sequence 1. If a sequence is missing, also unsubscribe and then subscribe again.

The engine sends at most four updates of one subscription in a second. Until the next update, it merges the changes. If more than 128 KiB of changes wait for a client, the engine drops them and sends a gap. A client that reads too slowly delays no other client.

After the last subscription of a state ends, the engine continues to watch the state for 15 seconds. A client that connects and subscribes again in this time gets a new snapshot, and the watch has no break.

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
| `overloaded` | The engine has too much work, or the client reached a limit. Send the request again after `retry_after_ms`. |
| `unauthorized` | The credential is not valid, or it does not permit the operation. |
| `not_found` | The engine does not have the object that the request names, or the client has no access to it. |
| `internal` | The engine has a defect, or the result does not fit in a frame. |

A client must accept a code that it does not know, because a later minor version can add one. These codes are separate from the fault codes of a worker.

## TypeScript

`apps/desktop/src/features/shared/protocol/client-bindings.ts` has these messages without the header, because the desktop shell reads the frames. [Development](../../docs/development.md#change-the-client-schema) tells how to regenerate the file.

# Worker contract

The engine and a worker exchange these messages on the stdin and stdout of the worker. The [wire contract](../README.md) gives the rules for frames, values, decode steps and sequences. The schema name is `worker` and the version is 1.0.

## Fixtures

| Path | Content | Test |
| --- | --- | --- |
| `commands/`, `events/` | Golden messages. | Decode the file and encode the result. The JSON value must be equal to the file. Check the typed values of at least the counters, the dictionary, the sample block, the fault and the messages about processes. |
| `tolerated/` | Valid messages in a different form. The name is `<direction>.<golden name>.<case>.json`. | The decoded value must be equal to the decoded golden message. |
| `rejected/` | Messages that a decoder must refuse. The name is `<direction>.<case>.json`. | The error must match the entry in `rejected.json`. |
| `rejected.json` | The `error` category of each file in `rejected/`. `request_id` and `sequence` are the values that the error gives. An absent field means that the error gives none. | Every file must have an entry. |
| `fault_codes.json` | The known fault codes. | Each code must decode to a known value. |

Each file holds one payload. A line feed follows it, which JSON permits. Read the files as bytes, because some rejected files are not valid UTF-8. A test must read the directories, so that a new file cannot stay without a check.

Generate these payloads in the test, because the files would be large: 100,000 levels of arrays, and a message of exactly 1,048,576 bytes.

## Envelopes

A command goes from the engine to the worker. An event goes from the worker to the engine. All fields are required unless the table says otherwise.

| Field | Command | Event |
| --- | --- | --- |
| `schema`, `major` | `"worker"`, `1` | `"worker"`, `1` |
| `sequence` | Position in this direction | Position in this direction |
| `request_id` | ID of the command | Optional. The command that the event answers. |
| `timeout_ms` | Time to answer | Not used |
| `command` or `event` | The message, with its `type` | The message, with its `type` |

A message about a bound target carries its `generation`. A receiver refuses a message for another generation. A worker answers such a command with `generation_mismatch`.

## Commands

| Type | Fields | Meaning |
| --- | --- | --- |
| `hello` | `version` {`major`, `minor`}, `features` | The first command. It starts the negotiation. |
| `enumerate` | Optional `pid` | Find the processes that the engine can select. With a `pid`, examine only that process. |
| `bind` | `target_id`, `generation`, `process`, optional `runtime_cookie` | Attach to one process. The answer is `bound` or a fault. |
| `stop` | `generation`, `session` | Stop one session. A session that already stopped is not an error. |
| `shutdown` | None | Close all sessions and then the worker. The application continues. |

A `session` is `{"kind": "watch"}` or `{"kind": "capture", "capture_id": "..."}`.

**Process identity.** `process` in `bind` has the fields `boot_id`, `pid` and `start_id`. The operating system can give the PID of a process that ended to a new process, so a PID alone never names a process. `boot_id` and `start_id` are opaque IDs. Only compare them, because their form depends on the operating system.

**Runtime cookie.** `runtime_cookie` is an opaque ID of one runtime instance. It changes when a process replaces its program, which keeps the process identity. It is absent in `bind` when the engine does not know it.

A worker refuses a `bind` whose identity or cookie is not that of the live process. The fault is `target_exited`.

**Order.** A worker answers the commands one at a time, in order. The engine waits for each answer before it sends the next command. A worker can close the connection when 16 commands wait. A `shutdown` after the hello does not wait: it interrupts the command that runs, which then has no answer. The end of the input has the same effect.

**Refused commands.** The fault is `invalid_command` for a command before the hello, a second hello, a second `bind` after a `bound`, and a `stop` without a target. The worker continues. When commands are missing, it sends the same fault without a `request_id` and then answers the command that arrived.

**Stop without a session.** No command starts a session yet. A `stop` for the correct generation thus has no answer.

**Exit code.** 0 after a shutdown or the end of the input between two frames. Any other end of the connection is not 0.

## Events

| Type | Fields |
| --- | --- |
| `hello` | `version`, `features`. It answers the hello command. |
| `enumerated` | `processes`, `omitted`. It answers the enumerate command. |
| `bound` | `target_id`, `generation`, `runtime_version`, `runtime_cookie`, `anchor` |
| `counters` | `generation`, `start`, `duration_ns`, `counters` |
| `progress` | `generation`, `capture_id`, `phase` (`recording`, `draining` or `indexing`), `elapsed_ns` |
| `dictionary` | `generation`, `capture_id`, `frames`, `stacks` |
| `sample_block` | `generation`, `capture_id`, `start`, `weight_unit`, `offsets_ns`, `threads`, `stacks`, `weights` |
| `gap` | `missing` {`first`, `last`}, `reason` (`queue_full`) |
| `finished` | `generation`, `session`, `outcome` (`complete` or `partial`), `start`, `end`, optional `events_lost` |
| `fault` | `code`, `message`, optional `generation` |

**Processes.** Each entry has a `process` identity, a `name` and a `probe`. An entry exists only for a live process of the same user that does not belong to Overclock. For an `enumerate` with a `pid`, the answer is a fault when there is no such entry: `target_exited`, `access_denied` or `target_excluded`. The process controls its `name`, so use it only as text for a person.

**Probe.** `{"result": "ready", "runtime_version": "11.0.1", "runtime_cookie": "..."}` or `{"result": "unavailable", "code": "timed_out", "message": "..."}`. `code` is a [fault code](#fault-codes). A process that the worker cannot attach to stays in the list with the reason.

**Size of the list.** `omitted` is the number of processes that the worker found but did not list. An answer has at most 512 processes. A `name` has at most 128 UTF-16 code units and no control character. The `message` of a probe has at most 300 printable ASCII characters. A `runtime_version` has at most 64 characters from `A-Z`, `a-z`, `0-9`, `.` and `-`. The answer then always fits in one frame, also with the longest JSON escapes. A decoder does not check these limits.

**Clock anchor.** `anchor`, and `start` and `end` of `finished`, have the fields `monotonic`, `utc` and `uncertainty_ns`. They give one moment on both clocks. All other `start` fields are monotonic times.

**Counter.** Each entry has `metric`, `unit` and `reading`. A reading is `{"validity": "valid", "value": 12.5}`, `{"validity": "reset"}` or `{"validity": "unavailable"}`. A counter without a valid value never has a zero instead. `duration_ns` is the measured interval.

**Unit.** `count`, `count_per_second`, `bytes`, `bytes_per_second`, `cores`, `percent`, `milliseconds` or `nanoseconds`.

**Dictionary.** A frame has `id` and the optional fields `method`, `module`, `module_version` and `method_token`. An absent field means that the worker could not resolve it. A stack has `id`, `frame` and an optional `parent`, which is the stack of the caller. The IDs belong to one capture. A dictionary comes before the first block or stack that uses its IDs.

**Sample block.** Entry `n` of each column describes sample `n`. An offset counts from `start`. A sample without a stack refers to a stack whose frame has no method.

**Absent loss count.** `events_lost` is absent when the worker does not know the number. Zero means that the runtime lost no event.

A sender splits a dictionary or a block that does not fit in one frame.

## Rules between fields

A sender and a receiver both check these rules. The category is `invalid_message`.

- `dictionary`: the frame IDs increase, and the stack IDs increase. The `parent` of a stack is lower than its `id`. Chains of parents therefore always end, also across messages.
- `sample_block`: the four columns have equal lengths. The offsets never decrease. `start` plus the last offset is a valid monotonic time.
- `gap`: `first` is not higher than `last`.
- `finished`: the monotonic time of `start` is not later than that of `end`.

A decoder checks one message at a time. The engine also checks that each used frame ID and stack ID exists.

## Fault codes

The set is open. A receiver keeps an unknown code as an unknown value and never maps it to a known one. A code has 1 to 64 characters from `a-z`, `0-9` and `_`.

| Code | Meaning |
| --- | --- |
| `target_exited` | The process ended. |
| `diagnostics_disabled_or_unavailable` | The worker cannot find a diagnostics endpoint of the process. |
| `access_denied` | The operating system refused access to the process. |
| `target_excluded` | The process belongs to Overclock, which never profiles itself. |
| `runtime_unsupported` | The worker does not support the runtime of the process. |
| `session_busy` | The runtime refused another session. |
| `incompatible_protocol` | The category is `wrong_schema` or `unsupported_major`, or the negotiation failed. |
| `unknown_command` | The category is `unknown_type`. |
| `invalid_command` | Any other category. |
| `generation_mismatch` | The command names another generation of the target. |
| `timed_out` | The timeout of the command ended first. |
| `internal` | The worker has a defect. |

## Messages that do not exist yet

The design also names the commands `watch` and `record`, and the event `runtime_events`. Their payloads belong to the issues that implement them. The same is true for the `kind` of a sample and the source location of a frame.

To add a message, add one message type in each implementation and at least one fixture.

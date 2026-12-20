# Wire contract

This directory is the contract between Overclock processes. Each implementation, in any language, obeys these rules and runs its tests against these files. The Rust implementation is `crates/protocol`.

| Path | Content |
| --- | --- |
| `frames/vectors.json` | Byte streams and the result that a frame reader gives for each one. |

## Frames

A frame is a 32-bit unsigned little-endian length and then that number of payload bytes. The length counts the payload only. A valid length is from 1 to 1,048,576.

A reader obeys these rules:

- Check the length before you allocate memory for the payload. Do not read a payload byte after a length that is not valid.
- A stream can return any number of bytes for one read. Continue until the header and the payload are complete.
- The end of the stream between two frames is a normal end. The end inside a header or a payload is an error.

A writer refuses a payload that is empty or above the limit, before it writes a byte. The sender then splits the message.

**After a frame error, close the stream.** The start of the next frame is unknown. The same applies when a caller cancels a read or a write, because a part of the frame is then lost or already on the stream.

### Vector format

Each entry in `frames/vectors.json` has these fields:

| Field | Meaning |
| --- | --- |
| `name` | The rule that the vector shows. |
| `stream` | The bytes of the stream, as a list of runs. A run has `hex` bytes and an optional repeat `count`. |
| `frames` | The payloads that the reader returns, one run for each payload. |
| `end` | The reason that the reader stops: `clean`, `empty`, `too_large` or `truncated`. |
| `unread` | The number of bytes that the reader leaves in the stream. |

When `end` is `clean`, a writer that gets `frames` writes exactly `stream`.

## Values

| Kind | JSON form | Rule |
| --- | --- | --- |
| Opaque ID | String | 1 to 64 characters from `A-Z`, `a-z`, `0-9`, `_` and `-`. |
| Feature name | String | 1 to 64 characters from `a-z`, `0-9` and `_`. |
| Integer | Number | Digits only. A sign, a fraction or an exponent is an error, so `-0`, `1.0` and `1e3` are not valid. The maximum is 9,007,199,254,740,991 (2^53 − 1). |
| Absolute time | String | Decimal nanoseconds, from −9,223,372,036,854,775,808 to 9,223,372,036,854,775,807. A monotonic time is never negative. |
| Measured value | Number | Any JSON number that a 64-bit float can hold. `1000`, `1000.0` and `1e3` are equal. A number that is too large, such as `1e999`, is an error. |

An absolute time has one valid text. `"01"`, `"+1"`, `"-0"`, `" 1"`, `"1.0"` and an empty string are errors. UTC times and monotonic times are different types, and a message never mixes them.

Some integers have a smaller range:

| Integer | Range |
| --- | --- |
| Sequence, target generation | 1 to 2^53 − 1 |
| `timeout_ms` | 1 to 600,000 |
| Major version, minor version | 0 to 4,294,967,295 |

A parser must keep every bit of a measured value. Some parsers round the last digit in their default mode.

## Versions and features

Each schema has a major and a minor version. The first message in each direction is a hello, which carries the version and the features of the sender. Each peer then calculates the same result:

1. If the major versions differ, the peers cannot exchange messages.
2. The common minor version is the lower one.
3. The common features are the features that both peers have. Ignore an unknown feature name. The order of the names has no meaning.

A peer must not send an optional field, an optional message or a new enum value that the result does not cover. A change that an older peer cannot ignore needs a new major version.

## Timeouts

A request carries `timeout_ms`, which is a duration and not a point in time. The deadline of the receiver starts when the receiver has the complete frame. The clocks of the two processes therefore do not need to agree. The sender keeps its own deadline, because the request itself can be late or lost.

## Sequences

Each direction of a connection counts its messages. The first message has sequence 1, and each subsequent message adds 1. A receiver compares each sequence with the one that it expects:

| Received sequence | Result |
| --- | --- |
| The expected one | No message is missing. |
| Higher | The messages from the expected one to the one before this message are missing. Continue after this message. |
| Lower | The message is stale or a duplicate. Ignore it. |

A sender that drops messages on purpose announces the exact range in a gap message. The gap message comes directly after the last dropped message, so that its range is equal to the missing range. Any other missing range, or an announced range that is not equal to the missing one, is a fault of the connection.

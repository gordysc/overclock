//! Runs the worker schema against the files in `contracts/worker`.

use std::collections::BTreeSet;
use std::fmt::Debug;
use std::fs;

use overclock_protocol::frame::{FrameError, MAX_PAYLOAD_BYTES, read_frame, write_frame};
use overclock_protocol::ids::{BootId, CaptureId, RequestId, RuntimeCookie, StartId, TargetId};
use overclock_protocol::message::{
    DecodeError, DecodeFailure, EncodeError, Envelope, decode, encode,
};
use overclock_protocol::sequence::{Observation, Sequence, SequenceRange, SequenceTracker};
use overclock_protocol::units::{FiniteValue, MonotonicNanos, TargetGeneration, Unit, UtcNanos};
use overclock_protocol::worker::{
    Bind, Bound, ClockAnchor, Command, CommandEnvelope, Counter, Counters, Dictionary,
    DiscoveredProcess, Enumerate, Enumerated, Event, EventEnvelope, Fault, FaultCode, Frame, Gap,
    GapReason, Probe, ProcessId, ProcessIdentity, Reading, SampleBlock, Stack, check_generation,
};
use serde::Deserialize;
use serde_json::Value;

/// The directory of the fixtures. Cargo sets the variable to the directory of this crate.
const CONTRACT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../contracts/worker");

/// Reads a fixture.
fn read(path: &str) -> Vec<u8> {
    fs::read(format!("{CONTRACT}/{path}")).expect(path)
}

/// Returns the names of the fixtures in a directory.
fn list(directory: &str) -> BTreeSet<String> {
    fs::read_dir(format!("{CONTRACT}/{directory}"))
        .expect(directory)
        .map(|entry| {
            entry
                .expect(directory)
                .file_name()
                .into_string()
                .expect("a UTF-8 name")
        })
        .collect()
}

/// Wraps one integer in a checked type.
fn one<T: TryFrom<u64, Error: Debug>>(value: u64) -> T {
    T::try_from(value).expect("in range")
}

/// Wraps integers in a checked type, so that the expected columns stay short.
fn many<T: TryFrom<u64, Error: Debug>>(values: &[u64]) -> Vec<T> {
    values.iter().copied().map(one).collect()
}

/// Creates the identity of a process on the machine of the fixtures.
fn identity(pid: u64, start_id: &str) -> ProcessIdentity {
    ProcessIdentity {
        boot_id: BootId::new("7c2d7c39-5f7c-4a0e-9d3b-2f1c8b6a4e10").expect("a valid ID"),
        pid: one(pid),
        start_id: StartId::new(start_id).expect("a valid ID"),
    }
}

/// Creates the runtime cookie of the fixtures.
fn cookie() -> RuntimeCookie {
    RuntimeCookie::new("9b1deb4d-3b7d-4bad-9bdd-2b0d7b3dcb6d").expect("a valid cookie")
}

/// Creates an event envelope that answers no request.
fn event(sequence: u64, event: Event) -> EventEnvelope {
    EventEnvelope {
        sequence: one(sequence),
        request_id: None,
        event,
    }
}

/// Creates a fault with a code that this version does not know.
fn unknown_fault(message: &str) -> Event {
    let code = serde_json::from_str(r#""a_later_code""#).expect("a valid code");
    assert!(matches!(code, FaultCode::Unknown(_)), "{code:?}");
    Event::Fault(Fault {
        code,
        message: message.to_owned(),
        generation: None,
    })
}

/// Decodes a fixture that must be valid.
fn golden<E: Envelope>(path: &str) -> E {
    decode(&read(path)).expect(path)
}

/// Asserts that each fixture in a directory survives a decode and an encode.
fn round_trip<E: Envelope>(directory: &str) {
    let files = list(directory);
    assert!(!files.is_empty(), "{directory}");
    for file in files {
        let path = format!("{directory}/{file}");
        let encoded = encode(&golden::<E>(&path)).expect(&path);
        // Compare JSON values, because the order of the fields has no meaning.
        let json = |bytes: &[u8]| serde_json::from_slice::<Value>(bytes).expect(&path);
        assert_eq!(json(&encoded), json(&read(&path)), "{path}");
    }
}

#[test]
fn golden_messages_round_trip() {
    round_trip::<CommandEnvelope>("commands");
    round_trip::<EventEnvelope>("events");
}

/// A round trip cannot show that a value is in the correct field. This test can.
#[test]
fn golden_data_has_the_expected_values() {
    let event = |name: &str| golden::<EventEnvelope>(&format!("events/{name}.json")).event;
    let generation: TargetGeneration = one(2);
    let capture_id = CaptureId::new("cap_01").expect("a valid ID");
    let start = MonotonicNanos::new(82_000_000_000).expect("in range");

    let valid = |value| Reading::Valid {
        value: FiniteValue::new(value).expect("finite"),
    };
    let counters = [
        ("process/cpu", Unit::Cores, valid(1.75)),
        (
            "System.Runtime/gc-heap-size",
            Unit::Bytes,
            valid(73_400_320.5),
        ),
        (
            "System.Runtime/alloc-rate",
            Unit::BytesPerSecond,
            valid(31.245270191439438),
        ),
        (
            "System.Runtime/exception-count",
            Unit::CountPerSecond,
            valid(0.5),
        ),
        ("System.Runtime/time-in-gc", Unit::Percent, valid(12.5)),
        ("http/duration", Unit::Milliseconds, valid(4.25)),
        ("gc/pause", Unit::Nanoseconds, valid(-0.5)),
        ("System.Runtime/gen-0-gc-count", Unit::Count, Reading::Reset),
        (
            "System.Runtime/threadpool-queue-length",
            Unit::Count,
            Reading::Unavailable,
        ),
    ]
    .map(|(metric, unit, reading)| Counter {
        metric: metric.to_owned(),
        unit,
        reading,
    });
    let duration_ns = one(1_000_250_000);
    let counters = Counters {
        generation,
        start,
        duration_ns,
        counters: counters.into(),
    };
    assert_eq!(event("counters"), Event::Counters(counters));

    let frame = |id, method: Option<&str>| Frame {
        id: one(id),
        method: method.map(str::to_owned),
        module: None,
        module_version: None,
        method_token: None,
    };
    let resolved = Frame {
        module: Some("Shop.dll".to_owned()),
        module_version: Some("3f2504e0-4f89-11d3-9a0c-0305e82c3301".to_owned()),
        method_token: Some(0x0600_0001),
        ..frame(1, Some("Shop.Größe.Berechne<\"T\">(日本語)"))
    };
    let stack = |id, parent: Option<u64>, frame| Stack {
        id: one(id),
        parent: parent.map(one),
        frame: one(frame),
    };
    let dictionary = Dictionary {
        generation,
        capture_id: capture_id.clone(),
        frames: vec![frame(0, None), resolved, frame(5, Some("Main"))],
        stacks: vec![
            stack(0, None, 5),
            stack(1, Some(0), 1),
            stack(7, Some(1), 0),
        ],
    };
    assert_eq!(event("dictionary"), Event::Dictionary(dictionary));

    let block = SampleBlock {
        generation,
        capture_id,
        start,
        weight_unit: Unit::Count,
        offsets_ns: many(&[0, 1_000_000, 1_000_000, 9_007_199_254_740_991]),
        threads: many(&[4711, 4711, 4712, 4711]),
        stacks: many(&[0, 1, 7, 1]),
        weights: many(&[1, 1, 2, 1]),
    };
    assert_eq!(event("sample_block"), Event::SampleBlock(block));

    let fault = Fault {
        code: FaultCode::TargetExited,
        message: "Prozess \"café\" 😀 😀\té\0\\".to_owned(),
        generation: Some(generation),
    };
    assert_eq!(event("fault"), Event::Fault(fault));
    assert_eq!(event("fault_unknown_code"), unknown_fault("m"));
}

/// The same check for the messages that find a process and attach to it.
#[test]
fn golden_process_messages_have_the_expected_values() {
    let command = |name: &str| golden::<CommandEnvelope>(&format!("commands/{name}.json")).command;
    let event = |name: &str| golden::<EventEnvelope>(&format!("events/{name}.json")).event;

    let enumerate = |pid| Command::Enumerate(Enumerate { pid });
    assert_eq!(command("enumerate"), enumerate(None));
    assert_eq!(command("enumerate_pid"), enumerate(Some(one(4711))));

    let bind = |runtime_cookie| {
        Command::Bind(Bind {
            target_id: TargetId::new("target-A").expect("a valid ID"),
            generation: one(2),
            process: identity(4711, "8234567"),
            runtime_cookie,
        })
    };
    assert_eq!(command("bind"), bind(Some(cookie())));
    assert_eq!(command("bind_without_cookie"), bind(None));

    let process = |process, name: &str, probe| DiscoveredProcess {
        process,
        name: name.to_owned(),
        probe,
    };
    let unavailable = |code, message: &str| Probe::Unavailable {
        code,
        message: message.to_owned(),
    };
    let ready = Probe::Ready {
        runtime_version: "11.0.1".to_owned(),
        runtime_cookie: cookie(),
    };
    let later_code = serde_json::from_str(r#""a_later_code""#).expect("a valid code");
    assert!(
        matches!(later_code, FaultCode::Unknown(_)),
        "{later_code:?}"
    );
    let enumerated = Enumerated {
        processes: vec![
            process(
                identity(1, "17"),
                "Überwachung 日本語",
                unavailable(
                    FaultCode::AccessDenied,
                    "Check that the process has the same user.",
                ),
            ),
            process(identity(4711, "8234567"), "Shop.Api", ready),
            process(
                ProcessIdentity {
                    pid: ProcessId::MAX,
                    ..identity(1, "start_Z-9")
                },
                "",
                unavailable(later_code, "m"),
            ),
        ],
        omitted: one(3),
    };
    assert_eq!(event("enumerated"), Event::Enumerated(enumerated));
    let empty = Enumerated {
        processes: vec![],
        omitted: one(0),
    };
    assert_eq!(event("enumerated_empty"), Event::Enumerated(empty));

    let bound = Bound {
        target_id: TargetId::new("target-A").expect("a valid ID"),
        generation: one(2),
        runtime_version: "11.0.1".to_owned(),
        runtime_cookie: cookie(),
        anchor: ClockAnchor {
            monotonic: MonotonicNanos::new(81_000_000_000).expect("in range"),
            utc: UtcNanos::new(1_790_000_000_000_000_000).expect("in range"),
            uncertainty_ns: one(1200),
        },
    };
    assert_eq!(event("bound"), Event::Bound(bound));
}

#[test]
fn tolerated_messages_decode_to_their_golden_value() {
    let files = list("tolerated");
    assert!(!files.is_empty());
    for file in files {
        let path = format!("tolerated/{file}");
        // The name is <direction>.<golden fixture>.<case>.json.
        let name = file.split('.').nth(1).expect("a golden name");
        if file.starts_with("command.") {
            let expected: CommandEnvelope = golden(&format!("commands/{name}.json"));
            assert_eq!(golden::<CommandEnvelope>(&path), expected, "{file}");
        } else {
            let expected: EventEnvelope = golden(&format!("events/{name}.json"));
            assert_eq!(golden::<EventEnvelope>(&path), expected, "{file}");
        }
    }
}

/// An entry of `rejected.json`.
#[derive(Deserialize)]
struct Rejected {
    /// The name of the file in `rejected`.
    file: String,
    /// The category of the error.
    error: String,
    /// The request ID that the error exposes.
    request_id: Option<RequestId>,
    /// The sequence that the error exposes.
    sequence: Option<Sequence>,
}

#[test]
fn rejected_messages_have_the_expected_category() {
    let index: Vec<Rejected> = serde_json::from_slice(&read("rejected.json")).expect("an index");
    let names = index.iter().map(|entry| entry.file.clone()).collect();
    assert_eq!(list("rejected"), names);

    for Rejected {
        file,
        error,
        request_id,
        sequence,
    } in index
    {
        let payload = read(&format!("rejected/{file}"));
        let result = if file.starts_with("command.") {
            decode::<CommandEnvelope>(&payload).map(|_| ())
        } else {
            decode::<EventEnvelope>(&payload).map(|_| ())
        };
        let refused = result.expect_err(&file);
        assert_eq!(refused.reason.category(), error, "{file}: {refused}");
        assert_eq!(
            (refused.request_id, refused.sequence),
            (request_id, sequence),
            "{file}"
        );
    }
}

#[test]
fn deep_nesting_is_an_error_and_not_a_stack_overflow() {
    let open = "[".repeat(100_000);
    let close = "]".repeat(100_000);
    let category = |text: String| {
        let error = decode::<EventEnvelope>(text.as_bytes()).expect_err("too deep");
        error.reason.category()
    };
    let header = r#"{"schema":"worker","major":"#;

    assert_eq!(category(open.clone()), "malformed_json");
    assert_eq!(
        category(format!(r#"{header}1,"event":{open}{close}}}"#)),
        "invalid_body"
    );
    assert_eq!(
        category(format!(r#"{header}2,"event":{open}{close}}}"#)),
        "unsupported_major"
    );
}

#[test]
fn every_listed_fault_code_is_known() {
    let codes: Vec<Value> = serde_json::from_slice(&read("fault_codes.json")).expect("a list");
    assert!(!codes.is_empty());
    for json in codes {
        let code: FaultCode = serde_json::from_value(json.clone()).expect("a code");
        assert!(!matches!(code, FaultCode::Unknown(_)), "{code:?}");
        assert_eq!(serde_json::to_value(code).expect("JSON"), json);
    }
}

#[test]
fn encoder_refuses_a_message_that_breaks_a_rule() {
    let missing = SequenceRange {
        first: one(2),
        last: one(1),
    };
    let gap = Gap {
        missing,
        reason: GapReason::QueueFull,
    };
    let result = encode(&event(3, Event::Gap(gap)));
    assert!(
        matches!(result, Err(EncodeError::InvalidMessage(_))),
        "{result:?}"
    );
}

#[test]
fn realistic_sample_block_fits_in_one_frame() {
    let samples = 8_192;
    let numbers = |step: u64, base: u64| (0..samples).map(|n| base + n * step).collect::<Vec<_>>();
    let block = SampleBlock {
        generation: one(1),
        capture_id: CaptureId::new("cap_01").expect("a valid ID"),
        start: MonotonicNanos::new(123_456_789_012_345).expect("in range"),
        weight_unit: Unit::Count,
        offsets_ns: many(&numbers(1_000_000, 0)),
        threads: many(&numbers(1, 1_000_000)),
        stacks: many(&numbers(1, 100_000)),
        weights: many(&numbers(0, 1)),
    };
    let envelope = event(1, Event::SampleBlock(block));
    let payload = encode(&envelope).expect("a valid block");
    assert!(
        payload.len() <= MAX_PAYLOAD_BYTES,
        "{} bytes",
        payload.len()
    );
    assert_eq!(decode(&payload), Ok(envelope));
}

/// The limits of the worker for one answer. Every value has its largest size in JSON: six bytes for
/// each UTF-16 unit of a name, and two bytes for a printable ASCII character of a message.
#[test]
fn largest_enumerated_event_fits_in_one_frame() {
    let longest_id = "a".repeat(64);
    let entry = DiscoveredProcess {
        process: ProcessIdentity {
            boot_id: BootId::new(&*longest_id).expect("a valid ID"),
            pid: ProcessId::MAX,
            start_id: StartId::new(&*longest_id).expect("a valid ID"),
        },
        // The contract forbids this character in a name. It has the size of the escapes that the C#
        // encoder uses for other characters.
        name: "\u{1}".repeat(128),
        probe: Probe::Unavailable {
            code: FaultCode::DiagnosticsDisabledOrUnavailable,
            message: "\"".repeat(300),
        },
    };
    let envelope = EventEnvelope {
        request_id: Some(RequestId::new(longest_id).expect("a valid ID")),
        ..event(
            9_007_199_254_740_991,
            Event::Enumerated(Enumerated {
                processes: vec![entry; 512],
                omitted: one(9_007_199_254_740_991),
            }),
        )
    };

    let payload = encode(&envelope).expect("a valid event");
    assert!(
        payload.len() <= MAX_PAYLOAD_BYTES,
        "{} bytes",
        payload.len()
    );
    // `assert!` and not `assert_eq!`, because a failure would print the complete list.
    assert!(decode(&payload) == Ok(envelope));
}

#[tokio::test]
async fn message_of_exactly_the_frame_limit_crosses_a_stream() {
    let fault = |length: usize| event(1, unknown_fault(&"x".repeat(length)));
    let overhead = encode(&fault(0)).expect("a valid fault").len();
    let largest = fault(MAX_PAYLOAD_BYTES - overhead);

    let mut stream = Vec::new();
    write_frame(&mut stream, &encode(&largest).expect("valid"))
        .await
        .expect("at the limit");
    let payload = read_frame(&mut stream.as_slice())
        .await
        .expect("valid")
        .expect("a frame");
    // `assert!` and not `assert_eq!`, because a failure would print 1 MiB.
    assert!(payload.len() == MAX_PAYLOAD_BYTES && decode(&payload) == Ok(largest));

    let too_large = encode(&fault(MAX_PAYLOAD_BYTES - overhead + 1)).expect("valid");
    let result = write_frame(&mut Vec::new(), &too_large).await;
    assert!(matches!(result, Err(FrameError::TooLarge(_))), "{result:?}");
}

/// A peer with a newer minor version can send an unknown type. The next message must still arrive,
/// and the tracker must not report a gap.
#[tokio::test]
async fn connection_survives_a_refused_message() {
    let mut stream = Vec::new();
    let unknown = br#"{"schema":"worker","major":1,"sequence":1,"event":{"type":"later"}}"#;
    write_frame(&mut stream, unknown)
        .await
        .expect("a valid frame");
    let next = event(2, unknown_fault("m"));
    write_frame(&mut stream, &encode(&next).expect("valid"))
        .await
        .expect("a valid frame");

    let mut stream = stream.as_slice();
    let mut tracker = SequenceTracker::new();
    let first = read_frame(&mut stream)
        .await
        .expect("valid")
        .expect("a frame");
    let DecodeError {
        reason, sequence, ..
    } = decode::<EventEnvelope>(&first).expect_err("an unknown type");
    assert_eq!(reason, DecodeFailure::UnknownType("later".to_owned()));
    let sequence = sequence.expect("a readable sequence");
    assert_eq!(tracker.observe(sequence, None), Observation::Contiguous);

    let second = read_frame(&mut stream)
        .await
        .expect("valid")
        .expect("a frame");
    let received = decode::<EventEnvelope>(&second).expect("a valid event");
    assert_eq!(
        tracker.observe(received.sequence, None),
        Observation::Contiguous
    );
    assert_eq!(received, next);
}

#[test]
fn messages_for_another_generation_are_refused() {
    // These messages are not about a bound target, so every receiver takes them.
    let without_target = [
        "hello.json",
        "enumerate.json",
        "enumerate_pid.json",
        "enumerated.json",
        "enumerated_empty.json",
        "gap.json",
        "fault_unknown_code.json",
        "shutdown.json",
    ];
    let check = |file: &str, received: Option<TargetGeneration>| {
        let expected = (!without_target.contains(&file)).then(|| match file {
            "progress.json" => TargetGeneration::MAX,
            _ => one(2),
        });
        assert_eq!(received, expected, "{file}");
        assert_eq!(
            check_generation(one(3), received).is_ok(),
            expected.is_none(),
            "{file}"
        );
        assert!(
            expected.is_none_or(|bound| check_generation(bound, received).is_ok()),
            "{file}"
        );
    };
    for file in list("events") {
        let envelope: EventEnvelope = golden(&format!("events/{file}"));
        check(&file, envelope.event.generation());
    }
    for file in list("commands") {
        let envelope: CommandEnvelope = golden(&format!("commands/{file}"));
        check(&file, envelope.command.generation());
    }
}

//! Runs the worker schema against the files in `contracts/worker`.

use std::collections::BTreeSet;
use std::fmt::Debug;
use std::fs;

use overclock_protocol::frame::{FrameError, MAX_PAYLOAD_BYTES, read_frame, write_frame};
use overclock_protocol::ids::{CaptureId, Feature, RequestId, TargetId};
use overclock_protocol::message::{
    DecodeError, DecodeFailure, EncodeError, Envelope, decode, encode,
};
use overclock_protocol::sequence::{Observation, Sequence, SequenceRange, SequenceTracker};
use overclock_protocol::units::{
    Count, FiniteValue, MonotonicNanos, RelativeNanos, TargetGeneration, TimeoutMillis, Unit,
    UtcNanos,
};
use overclock_protocol::version::{Capabilities, ProtocolVersion};
use overclock_protocol::worker::{
    Bound, ClockAnchor, Command, CommandEnvelope, Counter, Counters, Dictionary, Event,
    EventEnvelope, Fault, FaultCode, Finished, Frame, Gap, GapReason, Outcome, Phase, Progress,
    Reading, SampleBlock, Session, Stack, StackId, Stop, ThreadId, check_generation,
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

/// Wraps integers in a checked type, so that the expected messages stay short.
fn many<T: TryFrom<u64, Error: Debug>>(values: &[u64]) -> Vec<T> {
    values
        .iter()
        .map(|value| T::try_from(*value).expect("in range"))
        .collect()
}

/// Wraps one integer in a checked type.
fn one<T: TryFrom<u64, Error: Debug>>(value: u64) -> T {
    T::try_from(value).expect("in range")
}

/// Creates a monotonic time.
fn monotonic(nanos: i64) -> MonotonicNanos {
    MonotonicNanos::new(nanos).expect("in range")
}

/// Creates a clock anchor.
fn anchor(monotonic_nanos: i64, utc_nanos: i64) -> ClockAnchor {
    ClockAnchor {
        monotonic: monotonic(monotonic_nanos),
        utc: UtcNanos::new(utc_nanos).expect("in range"),
        uncertainty_ns: one(1200),
    }
}

/// The capture in all fixtures.
fn capture_id() -> CaptureId {
    CaptureId::new("cap_01").expect("a valid ID")
}

/// The capabilities in both hello fixtures.
fn capabilities() -> Capabilities {
    let features = ["gc_pauses", "clock_drift"].map(|name| Feature::new(name).expect(name));
    Capabilities {
        version: ProtocolVersion { major: 1, minor: 0 },
        features: features.into(),
    }
}

/// Creates an event envelope.
fn event(sequence: u64, request_id: Option<&str>, event: Event) -> EventEnvelope {
    EventEnvelope {
        sequence: one(sequence),
        request_id: request_id.map(|id| RequestId::new(id).expect(id)),
        event,
    }
}

/// The value of each fixture in `commands`.
fn commands() -> Vec<(&'static str, CommandEnvelope)> {
    let stop = |session| {
        Command::Stop(Stop {
            generation: one(2),
            session,
        })
    };
    let capture = Session::Capture {
        capture_id: capture_id(),
    };
    [
        ("hello.json", 1, 5_000, Command::Hello(capabilities())),
        ("stop_watch.json", 2, 5_000, stop(Session::Watch)),
        ("stop_capture.json", 3, 600_000, stop(capture)),
        ("shutdown.json", 4, 1, Command::Shutdown),
    ]
    .map(|(name, sequence, timeout, command)| {
        let envelope = CommandEnvelope {
            request_id: RequestId::new("req-1").expect("a valid ID"),
            sequence: one(sequence),
            timeout_ms: one::<TimeoutMillis>(timeout),
            command,
        };
        (name, envelope)
    })
    .into()
}

/// The value of each fixture in `events`.
fn events() -> Vec<(&'static str, EventEnvelope)> {
    let generation: TargetGeneration = one(2);
    let counter = |metric: &str, unit, reading| Counter {
        metric: metric.to_owned(),
        unit,
        reading,
    };
    let valid = |value| Reading::Valid {
        value: FiniteValue::new(value).expect("finite"),
    };
    let counters = Counters {
        generation,
        start: monotonic(82_000_000_000),
        duration_ns: one(1_000_250_000),
        counters: vec![
            counter("process/cpu", Unit::Cores, valid(1.75)),
            counter(
                "System.Runtime/gc-heap-size",
                Unit::Bytes,
                valid(73_400_320.5),
            ),
            counter(
                "System.Runtime/alloc-rate",
                Unit::BytesPerSecond,
                valid(31.245270191439438),
            ),
            counter(
                "System.Runtime/exception-count",
                Unit::CountPerSecond,
                valid(0.5),
            ),
            counter("System.Runtime/time-in-gc", Unit::Percent, valid(12.5)),
            counter("http/duration", Unit::Milliseconds, valid(4.25)),
            counter("gc/pause", Unit::Nanoseconds, valid(-0.5)),
            counter("System.Runtime/gen-0-gc-count", Unit::Count, Reading::Reset),
            counter(
                "System.Runtime/threadpool-queue-length",
                Unit::Count,
                Reading::Unavailable,
            ),
        ],
    };
    let unresolved = |id| Frame {
        id: one(id),
        method: None,
        module: None,
        module_version: None,
        method_token: None,
    };
    let stack = |id, parent: Option<u64>, frame| Stack {
        id: one(id),
        parent: parent.map(one),
        frame: one(frame),
    };
    let dictionary = Dictionary {
        generation,
        capture_id: capture_id(),
        frames: vec![
            unresolved(0),
            Frame {
                id: one(1),
                method: Some("Shop.Größe.Berechne<\"T\">(日本語)".to_owned()),
                module: Some("Shop.dll".to_owned()),
                module_version: Some("3f2504e0-4f89-11d3-9a0c-0305e82c3301".to_owned()),
                method_token: Some(0x0600_0001),
            },
            Frame {
                method: Some("Main".to_owned()),
                ..unresolved(5)
            },
        ],
        stacks: vec![
            stack(0, None, 5),
            stack(1, Some(0), 1),
            stack(7, Some(1), 0),
        ],
    };
    let sample_block = SampleBlock {
        generation,
        capture_id: capture_id(),
        start: monotonic(82_000_000_000),
        weight_unit: Unit::Count,
        offsets_ns: many(&[0, 1_000_000, 1_000_000, 9_007_199_254_740_991]),
        threads: many(&[4711, 4711, 4712, 4711]),
        stacks: many(&[0, 1, 7, 1]),
        weights: many(&[1, 1, 2, 1]),
    };
    let finished = Finished {
        generation,
        session: Session::Capture {
            capture_id: capture_id(),
        },
        outcome: Outcome::Complete,
        start: anchor(81_000_000_000, 1_790_000_000_000_000_000),
        end: anchor(96_000_000_000, 1_790_000_015_000_000_000),
        events_lost: Some(one(0)),
    };
    let finished_unknown_loss = Finished {
        session: Session::Watch,
        outcome: Outcome::Partial,
        start: anchor(0, -1),
        end: anchor(i64::MAX, i64::MAX),
        events_lost: None,
        ..finished.clone()
    };
    let fault = Fault {
        code: FaultCode::TargetExited,
        message: "Prozess \"café\" 😀 😀\té\0\\".to_owned(),
        generation: Some(generation),
    };
    let bound = Bound {
        target_id: TargetId::new("target-A").expect("a valid ID"),
        generation,
        runtime_version: "10.0.1".to_owned(),
        anchor: finished.start,
    };
    let progress = Progress {
        generation: TargetGeneration::MAX,
        capture_id: capture_id(),
        phase: Phase::Draining,
        elapsed_ns: RelativeNanos::MIN,
    };
    let missing = SequenceRange {
        first: one(4),
        last: one(6),
    };
    let gap = Gap {
        missing,
        reason: GapReason::QueueFull,
    };
    vec![
        (
            "hello.json",
            event(1, Some("req-1"), Event::Hello(capabilities())),
        ),
        ("bound.json", event(2, Some("req-2"), Event::Bound(bound))),
        ("counters.json", event(7, None, Event::Counters(counters))),
        (
            "progress.json",
            event(Sequence::MAX.get(), None, Event::Progress(progress)),
        ),
        (
            "dictionary.json",
            event(7, None, Event::Dictionary(dictionary)),
        ),
        (
            "sample_block.json",
            event(7, None, Event::SampleBlock(sample_block)),
        ),
        ("gap.json", event(7, None, Event::Gap(gap))),
        (
            "finished.json",
            event(7, Some("req-3"), Event::Finished(finished)),
        ),
        (
            "finished_unknown_loss.json",
            event(7, None, Event::Finished(finished_unknown_loss)),
        ),
        ("fault.json", event(7, Some("req-3"), Event::Fault(fault))),
        (
            "fault_unknown_code.json",
            event(7, None, unknown_fault("m")),
        ),
    ]
}

/// Creates a fault with a code that this version does not know.
fn unknown_fault(message: &str) -> Event {
    // The type of the unknown code has the same check as the decoder.
    let code = serde_json::from_str(r#""a_later_code""#).expect("a valid code");
    assert!(matches!(code, FaultCode::Unknown(_)), "{code:?}");
    Event::Fault(Fault {
        code,
        message: message.to_owned(),
        generation: None,
    })
}

/// Asserts that each fixture decodes to its value and that the value encodes to the fixture.
fn check_golden<E: Envelope + PartialEq + Debug>(directory: &str, golden: Vec<(&str, E)>) {
    // A fixture without a value here fails, and so does a value without a fixture.
    let names = golden.iter().map(|(name, _)| (*name).to_owned()).collect();
    assert_eq!(list(directory), names, "files in {directory}");

    for (name, expected) in golden {
        let payload = read(&format!("{directory}/{name}"));
        assert_eq!(decode::<E>(&payload).as_ref(), Ok(&expected), "{name}");
        let encoded = encode(&expected).expect(name);
        // Compare JSON values, because the order of the fields has no meaning.
        let json = |bytes: &[u8]| serde_json::from_slice::<Value>(bytes).expect(name);
        assert_eq!(json(&encoded), json(&payload), "{name}");
    }
}

#[test]
fn golden_messages_round_trip() {
    check_golden("commands", commands());
    check_golden("events", events());
}

#[test]
fn tolerated_messages_decode_to_their_golden_value() {
    let files = list("tolerated");
    assert!(!files.is_empty());
    for file in files {
        let payload = read(&format!("tolerated/{file}"));
        // The name is <direction>.<golden fixture>.<case>.json.
        let golden = format!("{}.json", file.split('.').nth(1).expect("a golden name"));
        if file.starts_with("command.") {
            let expected = decode::<CommandEnvelope>(&read(&format!("commands/{golden}")));
            assert!(expected.is_ok() && decode(&payload) == expected, "{file}");
        } else {
            let expected = decode::<EventEnvelope>(&read(&format!("events/{golden}")));
            assert!(expected.is_ok() && decode(&payload) == expected, "{file}");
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
    let result = encode(&event(3, None, Event::Gap(gap)));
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
        capture_id: capture_id(),
        start: monotonic(123_456_789_012_345),
        weight_unit: Unit::Count,
        offsets_ns: many(&numbers(1_000_000, 0)),
        threads: many::<ThreadId>(&numbers(1, 1_000_000)),
        stacks: many::<StackId>(&numbers(1, 100_000)),
        weights: many::<Count>(&numbers(0, 1)),
    };
    let envelope = event(1, None, Event::SampleBlock(block));
    let payload = encode(&envelope).expect("a valid block");
    assert!(
        payload.len() <= MAX_PAYLOAD_BYTES,
        "{} bytes",
        payload.len()
    );
    assert_eq!(decode(&payload), Ok(envelope));
}

#[tokio::test]
async fn message_of_exactly_the_frame_limit_crosses_a_stream() {
    let fault = |length: usize| event(1, None, unknown_fault(&"x".repeat(length)));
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
    let next = event(2, None, unknown_fault("m"));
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
    // A hello, a gap and a fault without a target have no generation, so every receiver takes them.
    let without_target = ["hello.json", "gap.json", "fault_unknown_code.json"];
    for (name, envelope) in events() {
        let expected = match name {
            "progress.json" => Some(TargetGeneration::MAX),
            _ => (!without_target.contains(&name)).then(|| one(2)),
        };
        let generation = envelope.event.generation();
        assert_eq!(generation, expected, "{name}");
        assert_eq!(
            check_generation(one(3), generation).is_ok(),
            expected.is_none(),
            "{name}"
        );
        assert!(expected.is_none_or(|bound| check_generation(bound, generation).is_ok()));
    }
    for (name, envelope) in commands() {
        let expected = name.starts_with("stop").then(|| one(2));
        assert_eq!(envelope.command.generation(), expected, "{name}");
    }
}

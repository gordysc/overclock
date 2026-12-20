//! Tests the limits of the shared types, the version negotiation and the sequence tracker.

use std::fmt::Debug;

use overclock_protocol::ids::{
    BootId, Feature, RequestId, RuntimeCookie, Secret, StartId, TopicName,
};
use overclock_protocol::sequence::{Observation, Sequence, SequenceRange, SequenceTracker};
use overclock_protocol::units::{
    Count, FiniteValue, MAX_JSON_INTEGER, MonotonicNanos, RelativeNanos, TargetGeneration,
    TimeoutMillis, UtcNanos,
};
use overclock_protocol::version::{Capabilities, IncompatibleVersionError, ProtocolVersion};
use overclock_protocol::worker::ProcessId;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Asserts that `T` decodes each `valid` JSON text and writes it back unchanged, and that it
/// refuses each `invalid` one.
fn check<T: Serialize + DeserializeOwned + Debug>(valid: &[&str], invalid: &[&str]) {
    for text in valid {
        let value: T = serde_json::from_str(text).expect(text);
        assert_eq!(serde_json::to_string(&value).expect(text), *text);
    }
    for text in invalid {
        let result = serde_json::from_str::<T>(text);
        assert!(result.is_err(), "{text} should be refused: {result:?}");
    }
}

#[test]
fn ids_are_short_ascii_text() {
    let quoted = |length: usize| format!("{:?}", "a".repeat(length));
    let longest = quoted(64);
    let too_long = quoted(65);
    let ids = [r#""a""#, r#""aZ09_-""#, &longest];
    let not_ids = [
        r#""""#, &too_long, r#""é""#, r#""a b""#, r#""a.b""#, "1", "null",
    ];
    check::<RequestId>(&ids, &not_ids);
    check::<BootId>(&ids, &not_ids);
    check::<StartId>(&ids, &not_ids);
    check::<RuntimeCookie>(&ids, &not_ids);
    check::<Feature>(&[r#""gc_pauses2""#], &[r#""GC""#, r#""gc-pauses""#]);
    check::<TopicName>(
        &[r#""live_counters2""#],
        &[r#""Live""#, r#""live-counters""#],
    );
    // The constructor and the decoder use the same check.
    assert!(RequestId::new("é").is_err());
}

#[test]
fn secrets_are_64_lowercase_hexadecimal_characters() {
    let quoted = |text: &str, count: usize| format!("{:?}", text.repeat(count));
    check::<Secret>(
        &[&quoted("0", 64), &quoted("9", 64), &quoted("af", 32)],
        &[
            r#""""#,
            &quoted("a", 63),
            &quoted("a", 65),
            &quoted("A", 64),
            &quoted("g", 64),
            // 64 bytes, but only 32 characters.
            &quoted("é", 32),
            "null",
        ],
    );
}

#[test]
fn random_bytes_become_the_secret_with_the_same_digits() {
    let mut bytes = [0; 32];
    bytes[0] = 0x0f;
    bytes[31] = 0xa0;
    let text = format!("0f{}a0", "00".repeat(30));

    let secret = Secret::from_random(bytes);

    assert_eq!(secret.expose(), text);
    assert_eq!(secret, Secret::new(text).expect("a valid secret"));
}

#[test]
fn secrets_are_equal_only_when_every_character_is_equal() {
    let secret = |text: String| Secret::new(text).expect("a valid secret");
    let zeros = || secret("0".repeat(64));

    assert_eq!(zeros(), zeros());
    for position in 0..64 {
        let mut other = "0".repeat(64);
        other.replace_range(position..=position, "1");
        assert_ne!(zeros(), secret(other), "position {position}");
    }
}

#[test]
fn integers_stay_in_range_and_have_one_form() {
    check::<Count>(
        &["0", "9007199254740991"],
        &[
            "9007199254740992",
            "18446744073709551616",
            "-1",
            "-0",
            "1.0",
            "1e3",
            r#""1""#,
            "null",
        ],
    );
    check::<RelativeNanos>(&["0", "9007199254740991"], &["9007199254740992"]);
    check::<Sequence>(&["1", "9007199254740991"], &["0", "9007199254740992"]);
    check::<TargetGeneration>(&["1", "9007199254740991"], &["0", "9007199254740992"]);
    check::<ProcessId>(&["1", "2147483647"], &["0", "2147483648", "-1", "null"]);
    check::<TimeoutMillis>(&["1", "600000"], &["0", "600001"]);
    assert!(Count::new(MAX_JSON_INTEGER + 1).is_err());
}

#[test]
fn absolute_times_are_canonical_decimal_strings() {
    let not_canonical = [
        r#""01""#,
        r#""+1""#,
        r#""-0""#,
        r#""-01""#,
        r#""""#,
        r#"" 1""#,
        r#""1 ""#,
        r#""1.0""#,
        r#""1e3""#,
        r#""9223372036854775808""#,
        "1",
        "null",
    ];
    check::<UtcNanos>(
        &[
            r#""0""#,
            r#""-1""#,
            r#""9223372036854775807""#,
            r#""-9223372036854775808""#,
        ],
        &[&not_canonical[..], &[r#""-9223372036854775809""#]].concat(),
    );
    check::<MonotonicNanos>(
        &[r#""0""#, r#""9223372036854775807""#],
        &[&not_canonical[..], &[r#""-1""#]].concat(),
    );
    assert!(MonotonicNanos::new(-1).is_err());

    let latest = MonotonicNanos::new(i64::MAX).expect("the maximum");
    assert_eq!(latest.checked_add(RelativeNanos::MIN), Some(latest));
    assert_eq!(
        latest.checked_add(RelativeNanos::new(1).expect("in range")),
        None
    );
}

#[test]
fn measured_values_are_finite_and_exact() {
    // The default parser of serde_json returns a different last digit for the second number.
    check::<FiniteValue>(
        &["12.5", "31.245270191439438", "-0.25"],
        &["1e999", "NaN", "Infinity", r#""1""#, "null"],
    );
    // A measured value accepts every JSON number, also one that looks like an integer.
    for text in ["1000", "1e3", "1000.0"] {
        let value: FiniteValue = serde_json::from_str(text).expect(text);
        assert_eq!(value.get(), 1000.0, "{text}");
    }
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(FiniteValue::new(value).is_err(), "{value}");
    }
}

#[test]
fn negotiation_gives_both_peers_the_common_part() {
    let peer = |major, minor, features: &[&str]| Capabilities {
        version: ProtocolVersion { major, minor },
        features: features
            .iter()
            .map(|name| Feature::new(*name).expect(name))
            .collect(),
    };
    let ours = peer(1, 2, &["a", "b"]);

    for (theirs, expected) in [
        (peer(1, 2, &["a", "b"]), peer(1, 2, &["a", "b"])),
        (peer(1, 0, &["b", "not_known_here"]), peer(1, 0, &["b"])),
        (peer(1, 9, &[]), peer(1, 2, &[])),
    ] {
        assert_eq!(
            ours.negotiate(&theirs).as_ref(),
            Ok(&expected),
            "{theirs:?}"
        );
        assert_eq!(theirs.negotiate(&ours), Ok(expected), "{theirs:?}");
    }
    for major in [0, 2] {
        let error = IncompatibleVersionError {
            ours: 1,
            theirs: major,
        };
        assert_eq!(ours.negotiate(&peer(major, 2, &["a"])), Err(error));
    }
}

#[test]
fn tracker_classifies_every_sequence() {
    use Observation::{AnnouncedGap, Contiguous, MismatchedGap, Stale, UnannouncedGap};

    const MAX: u64 = MAX_JSON_INTEGER;
    let sequence = |value| Sequence::new(value).expect("a valid sequence");
    let range = |first, last| SequenceRange {
        first: sequence(first),
        last: sequence(last),
    };
    let mismatch = |missing, announced| MismatchedGap { missing, announced };

    // The messages before the last one, the last one with its announcement, and the result.
    for (before, received, announced, expected) in [
        (&[][..], 1, None, Contiguous),
        (&[], 3, None, UnannouncedGap(range(1, 2))),
        (&[1], 2, None, Contiguous),
        (&[1], 3, None, UnannouncedGap(range(2, 2))),
        (&[1], 1_000, None, UnannouncedGap(range(2, 999))),
        (&[1, 2], 2, None, Stale),
        (&[1, 2, 3], 1, None, Stale),
        (&[1, 5], 3, None, Stale),
        // The tracker continues after a gap.
        (&[1, 5], 6, None, Contiguous),
        (&[1], MAX, None, UnannouncedGap(range(2, MAX - 1))),
        (&[MAX - 1], MAX, None, Contiguous),
        (&[MAX], MAX, None, Stale),
        (&[1], 4, Some(range(2, 3)), AnnouncedGap(range(2, 3))),
        (&[], 2, Some(range(1, 1)), AnnouncedGap(range(1, 1))),
        (
            &[1],
            5,
            Some(range(2, 3)),
            mismatch(Some(range(2, 4)), range(2, 3)),
        ),
        (
            &[1],
            4,
            Some(range(2, 4)),
            mismatch(Some(range(2, 3)), range(2, 4)),
        ),
        (&[1], 2, Some(range(1, 1)), mismatch(None, range(1, 1))),
        (&[1, 2], 2, Some(range(1, 1)), Stale),
    ] {
        let mut tracker = SequenceTracker::new();
        for &value in before {
            let _ = tracker.observe(sequence(value), None);
        }
        let observation = tracker.observe(sequence(received), announced);
        assert_eq!(observation, expected, "{received} after {before:?}");
    }
    assert_eq!(Sequence::MIN.next(), Some(sequence(2)));
    assert_eq!(Sequence::MAX.next(), None);
}

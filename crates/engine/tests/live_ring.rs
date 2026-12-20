//! Checks the limits, the queries and the cost of the live ring with a manual clock.

use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use allocation_counter::measure;
use overclock_engine::evidence::{
    Clock, LiveLimits, LivePayload, LiveQuery, LiveRing, LiveSnapshot, StreamKey, SystemClock,
    TimeRange,
};
use overclock_protocol::ids::{TargetId, WorkspaceId};
use overclock_protocol::sequence::{Sequence, SequenceRange};
use overclock_protocol::units::{
    FiniteValue, MonotonicNanos, RelativeNanos, TargetGeneration, Unit, UtcNanos,
};
use overclock_protocol::worker::{Counter, Counters, Gap, GapReason, Reading};

/// A clock that moves only when a test moves it.
#[derive(Debug)]
struct ManualClock(Mutex<Instant>);

impl ManualClock {
    /// Creates a clock that a ring and a test can share.
    fn shared() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Instant::now())))
    }

    /// Moves the clock forward.
    fn advance(&self, time: Duration) {
        *self.0.lock().expect("clock lock poisoned") += time;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.0.lock().expect("clock lock poisoned")
    }

    fn utc(&self) -> UtcNanos {
        UtcNanos::new(0).expect("a valid time")
    }

    fn monotonic(&self) -> MonotonicNanos {
        time(0)
    }
}

/// Creates a ring that has only a size limit.
fn ring_with(max_bytes: usize) -> LiveRing {
    let limits = LiveLimits {
        max_bytes,
        ..LiveLimits::default()
    };
    LiveRing::new(limits, ManualClock::shared())
}

fn stream(workspace: &str, target: &str, generation: u64) -> StreamKey {
    StreamKey {
        workspace: WorkspaceId::new(workspace).expect("a valid ID"),
        target: TargetId::new(target).expect("a valid ID"),
        generation: TargetGeneration::new(generation).expect("a valid generation"),
    }
}

fn time(nanos: i64) -> MonotonicNanos {
    MonotonicNanos::new(nanos).expect("a valid time")
}

/// Counters of generation 1 from `start` for `duration`, without a counter.
fn interval(start: i64, duration: u64) -> LivePayload {
    LivePayload::Counters(Counters {
        generation: TargetGeneration::MIN,
        start: time(start),
        duration_ns: RelativeNanos::new(duration).expect("a valid duration"),
        counters: Vec::new(),
    })
}

/// Counters of generation 1 with `count` values, whose lists have spare capacity.
fn many_counters(count: usize) -> LivePayload {
    let LivePayload::Counters(mut message) = interval(0, 1) else {
        unreachable!("`interval` creates counters");
    };
    message.counters.reserve_exact(2 * count);
    message.counters.extend((0..count).map(|_| {
        let mut metric = String::with_capacity(64);
        metric.push_str("cpu-usage");
        Counter {
            metric,
            unit: Unit::Cores,
            reading: Reading::Unavailable,
        }
    }));
    LivePayload::Counters(message)
}

/// The smallest message that a stream can hold.
fn gap() -> LivePayload {
    LivePayload::Gap(Gap {
        missing: SequenceRange {
            first: Sequence::MIN,
            last: Sequence::MIN,
        },
        reason: GapReason::QueueFull,
    })
}

fn append(ring: &LiveRing, stream: &StreamKey, payload: LivePayload) {
    ring.append(stream, payload).expect("the same generation");
}

/// Reads one page of `stream` in the range from `start` to `end`.
fn page(
    ring: &LiveRing,
    stream: &StreamKey,
    (start, end): (i64, i64),
    after: Option<u64>,
    limit: usize,
) -> LiveSnapshot {
    ring.query(&LiveQuery {
        stream,
        range: TimeRange::new(time(start), time(end)).expect("a valid range"),
        after,
        limit: NonZeroUsize::new(limit).expect("a limit above zero"),
    })
}

/// Reads all entries of `stream` in the range from `start` to `end`.
fn read(ring: &LiveRing, stream: &StreamKey, range: (i64, i64)) -> LiveSnapshot {
    page(ring, stream, range, None, usize::MAX)
}

fn sequences(snapshot: &LiveSnapshot) -> Vec<u64> {
    let entries = snapshot.entries.iter();
    entries.map(|entry| entry.sequence()).collect()
}

/// The longest range.
const ALL: (i64, i64) = (0, i64::MAX);

/// Creates a message of one layout.
type Layout = fn() -> LivePayload;

#[test]
fn a_range_refuses_an_end_before_its_start() {
    assert!(TimeRange::new(time(5), time(4)).is_err());
    let empty = TimeRange::new(time(5), time(5)).expect("an empty range is valid");
    assert_eq!((empty.start(), empty.end()), (time(5), time(5)));
}

#[test]
fn counters_match_when_their_interval_overlaps_the_half_open_range() {
    let cases = [
        // start, duration, range, matches
        (0, 10, (10, 20), false),
        (0, 11, (10, 20), true),
        (19, 10, (10, 20), true),
        (20, 10, (10, 20), false),
        (0, 100, (10, 20), true),
        (10, 0, (10, 20), true),
        (19, 0, (10, 20), true),
        (20, 0, (10, 20), false),
        (0, 100, (10, 10), false),
        (10, 0, (10, 10), false),
        (0, 1, (0, i64::MAX), true),
        (i64::MAX - 1, 100, (i64::MAX - 1, i64::MAX), true),
        (i64::MAX, 0, (0, i64::MAX), false),
    ];
    let stream = stream("w", "t", 1);
    for (start, duration, range, matches) in cases {
        let ring = LiveRing::default();
        append(&ring, &stream, interval(start, duration));
        let found = !read(&ring, &stream, range).entries.is_empty();
        assert_eq!(found, matches, "{start} + {duration} in {range:?}");
    }
}

#[test]
fn a_gap_comes_with_each_range_that_it_can_hide_data_in() {
    let (ring, stream) = (LiveRing::default(), stream("w", "t", 1));
    // Gap 1, counters 2 at 10..20, gaps 3 and 4, counters 5 at 40..50, gap 6.
    for payload in [
        gap(),
        interval(10, 10),
        gap(),
        gap(),
        interval(40, 10),
        gap(),
    ] {
        append(&ring, &stream, payload);
    }

    let cases: [((i64, i64), &[u64]); 9] = [
        ((0, 10), &[1]),
        ((10, 20), &[1, 2, 3, 4]),
        ((25, 30), &[3, 4]),
        ((40, 50), &[3, 4, 5, 6]),
        ((50, 60), &[6]),
        ((15, 45), &[1, 2, 3, 4, 5, 6]),
        ((30, 30), &[]),
        ((0, 0), &[]),
        (ALL, &[1, 2, 3, 4, 5, 6]),
    ];
    for (range, expected) in cases {
        let whole = read(&ring, &stream, range);
        assert_eq!(sequences(&whole), expected, "{range:?}");
        assert_eq!(whole.next, None, "{range:?}");

        // Pages of every size join to the same result.
        for limit in 1..=7 {
            let (mut joined, mut after) = (Vec::new(), None);
            loop {
                let part = page(&ring, &stream, range, after, limit);
                assert!(part.entries.len() <= limit, "{range:?} by {limit}");
                joined.extend(sequences(&part));
                assert!(joined.len() <= expected.len(), "{joined:?} by {limit}");
                after = part.next;
                if after.is_none() {
                    break;
                }
            }
            assert_eq!(joined, expected, "{range:?} by {limit}");
        }
    }
}

#[test]
fn an_entry_leaves_after_the_age_limit_without_an_append() {
    let clock = ManualClock::shared();
    let ring = LiveRing::new(LiveLimits::default(), clock.clone());
    let stream = stream("w", "t", 1);
    let empty_revision = read(&ring, &stream, ALL).revision;
    append(&ring, &stream, interval(100, 10));
    let first = read(&ring, &stream, ALL);
    clock.advance(Duration::from_secs(1));
    append(&ring, &stream, interval(110, 10));

    clock.advance(Duration::from_secs(599));
    let full = read(&ring, &stream, ALL);
    assert_eq!(sequences(&full), [1, 2], "exactly ten minutes old");
    assert_eq!(full.available_from, Some(time(100)));

    clock.advance(Duration::from_nanos(1));
    let late = read(&ring, &stream, ALL);
    assert_eq!(sequences(&late), [2], "one nanosecond too old");
    assert_eq!(late.available_from, Some(time(110)));

    clock.advance(Duration::from_secs(1));
    let empty = read(&ring, &stream, ALL);
    assert_eq!(empty, LiveSnapshot::default());
    assert_eq!(full.entries.len(), 2, "a result keeps its entries");

    // Every change of the content gives another revision.
    let revisions = [empty_revision, first.revision, full.revision, late.revision];
    for (index, revision) in revisions.iter().enumerate() {
        assert!(!revisions[..index].contains(revision), "{revisions:?}");
    }
}

#[test]
fn streams_never_mix() {
    let ring = LiveRing::default();
    let streams = [
        stream("w", "t", 1),
        stream("W", "t", 1),
        stream("w", "T", 1),
        stream("w", "t", 2),
    ];
    for (start, stream) in (0..).zip(&streams) {
        let LivePayload::Counters(mut counters) = interval(start, 1) else {
            unreachable!("`interval` creates counters");
        };
        counters.generation = stream.generation;
        append(&ring, stream, LivePayload::Counters(counters));
        append(&ring, stream, gap());
    }

    for (index, stream) in (0..).zip(&streams) {
        let snapshot = read(&ring, stream, ALL);
        assert_eq!(sequences(&snapshot), [2 * index + 1, 2 * index + 2]);
        assert_eq!(snapshot.available_from, Some(time(index as i64)));
    }
    // A target of another workspace looks the same as one that does not exist.
    for other in [stream("other", "t", 1), stream("w", "unknown", 1)] {
        assert_eq!(read(&ring, &other, ALL), LiveSnapshot::default());
    }
}

#[test]
fn counters_of_another_generation_are_refused() {
    let (ring, stream) = (LiveRing::default(), stream("w", "t", 2));
    assert!(ring.append(&stream, interval(0, 1)).is_err());
    assert_eq!(read(&ring, &stream, ALL), LiveSnapshot::default());
}

#[test]
fn readings_pass_through_without_a_change() {
    let value = |value| Reading::Valid {
        value: FiniteValue::new(value).expect("a finite value"),
    };
    let readings = [
        Reading::Reset,
        Reading::Unavailable,
        value(0.0),
        value(1e300),
    ];
    let sent = LivePayload::Counters(Counters {
        generation: TargetGeneration::MIN,
        start: time(0),
        duration_ns: RelativeNanos::MIN,
        counters: Vec::from(readings.map(|reading| Counter {
            metric: "cpu-usage".to_owned(),
            unit: Unit::Cores,
            reading,
        })),
    });
    let (ring, stream) = (LiveRing::default(), stream("w", "t", 1));
    append(&ring, &stream, sent.clone());
    assert_eq!(read(&ring, &stream, ALL).entries[0].payload(), &sent);
}

/// The charge of the entries is equal to the memory that they allocate.
#[test]
fn the_size_limit_is_exact() {
    let stream = stream("workspace", "target", 1);
    let fill = |ring: &LiveRing| {
        for _ in 0..5 {
            append(ring, &stream, many_counters(3));
            append(ring, &stream, gap());
        }
    };
    let ring = ring_with(usize::MAX);
    let allocated = measure(|| fill(&ring)).bytes_current;
    let allocated = usize::try_from(allocated).expect("the ring holds memory");

    for (max_bytes, oldest) in [(allocated, 1), (allocated - 1, 2)] {
        let ring = ring_with(max_bytes);
        fill(&ring);
        let kept = sequences(&read(&ring, &stream, ALL));
        assert_eq!(kept, Vec::from_iter(oldest..=10), "{max_bytes} bytes");
    }
}

/// The old and the new slots exist together while the ring grows. The limits here include those that
/// the ring reaches at that moment.
#[test]
fn a_ring_that_grows_stays_in_its_memory_limit() {
    let stream = stream("w", "t", 1);
    for max_bytes in (1024..50_000).step_by(128) {
        let ring = ring_with(max_bytes);
        let used = measure(|| (0..300).for_each(|_| append(&ring, &stream, gap())));
        // The ring copies the two IDs of a message before it makes room.
        let highest = max_bytes as u64 + 2;
        assert!(used.bytes_max <= highest, "{max_bytes}: {used:?}");
    }
}

#[test]
fn a_message_above_the_whole_limit_does_not_stay() {
    let (ring, stream) = (ring_with(4096), stream("w", "t", 1));
    append(&ring, &stream, interval(0, 1));
    append(&ring, &stream, many_counters(1000));
    assert_eq!(read(&ring, &stream, ALL), LiveSnapshot::default());

    append(&ring, &stream, interval(5, 1));
    let snapshot = read(&ring, &stream, ALL);
    assert_eq!(sequences(&snapshot), [3], "the ring still works");
    assert_eq!(snapshot.available_from, Some(time(5)));
}

/// Fills a ring of the default size with one layout after the other and checks its real memory.
#[test]
fn a_full_ring_stays_in_its_memory_limit() {
    const LIMIT: u64 = 128 * 1024 * 1024;
    let (ring, stream) = (
        ring_with(LiveLimits::default().max_bytes),
        stream("w", "t", 1),
    );
    let payloads: [(&str, Layout, usize); 3] = [
        ("smallest", gap, 1_000_000),
        ("1,000 counters", || many_counters(1000), 1_500),
        ("smallest again", gap, 1_000_000),
    ];
    let mut held = 0;
    for (name, payload, count) in payloads {
        let incoming = measure(|| drop(payload())).bytes_max + 1024;
        let used = measure(|| (0..count).for_each(|_| append(&ring, &stream, payload())));
        let highest = held + used.bytes_max;
        held = held
            .checked_add_signed(used.bytes_current)
            .expect("the ring never frees more than it held");
        println!("{name}: {held} bytes held, at most {highest}");

        assert!(held <= LIMIT, "{name}: {held} bytes held");
        assert!(held > LIMIT / 10 * 9, "{name}: only {held} bytes held");
        assert!(highest <= LIMIT + incoming, "{name}: {highest} bytes");
    }
}

/// The worst layout: the largest number of entries, and all except one are of another stream.
#[test]
fn a_full_ring_is_fast_to_query_and_to_append_to() {
    const APPENDS: u64 = 10_000;
    let ring = ring_with(LiveLimits::default().max_bytes);
    let (small, large) = (stream("w", "s", 1), stream("w", "t", 1));
    (0..1_000_000).for_each(|_| append(&ring, &large, gap()));
    append(&ring, &small, interval(0, 1));

    let started = Instant::now();
    let snapshot = read(&ring, &small, ALL);
    let elapsed = started.elapsed();
    println!("query: {elapsed:?}");
    assert_eq!(snapshot.entries.len(), 1);
    assert!(elapsed < Duration::from_millis(500), "{elapsed:?}");

    let used = measure(|| (0..APPENDS).for_each(|_| append(&ring, &large, gap())));
    println!("append: {} bytes", used.bytes_total / APPENDS);
    assert!(used.bytes_total / APPENDS < 1024, "{used:?}");
}

#[test]
fn the_system_clock_gives_the_current_utc_time() {
    let seconds = SystemClock.utc().get() / 1_000_000_000;
    let after_2025 = 1_767_225_600;
    assert!(seconds > after_2025, "{seconds}");
}

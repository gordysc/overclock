//! Checks that a capture keeps its counters after the live ring forgets them.

use std::fs;
use std::num::NonZeroUsize;
use std::sync::atomic::Ordering;

use overclock_protocol::ids::{TargetId, WorkspaceId};
use overclock_protocol::units::{FiniteValue, RelativeNanos, TargetGeneration};
use overclock_protocol::worker::{Counter, FaultCode, Finished};

use super::*;
use crate::evidence::catalog::TRANSACTION_BYTES;
use crate::evidence::catalog::tests::{Place, StopAt};
use crate::evidence::recording::index_bytes;
use crate::evidence::recording::tests::{
    RING_BYTES, anchor, capture, complete, dictionary, gap, new_disk, samples, saved, start,
    store_at, store_on, workspace,
};
use crate::evidence::{
    CaptureState, EvidenceStore, LiveQuery, ManifestMember, MemberEnd, StreamKey, WriteStep,
};

const SECOND: i64 = 1_000_000_000;

fn range(start: i64, end: i64) -> TimeRange {
    let time = |nanos| MonotonicNanos::new(nanos).expect("a valid time");
    TimeRange::new(time(start), time(end)).expect("a valid range")
}

/// Counters of generation 1 with one value, which is the start.
pub(in crate::evidence) fn counters(start: i64, duration: u64) -> Counters {
    Counters {
        generation: TargetGeneration::MIN,
        start: MonotonicNanos::new(start).expect("a valid time"),
        duration_ns: RelativeNanos::new(duration).expect("a valid duration"),
        counters: vec![counter("cpu", Some(start as f64))],
    }
}

/// A counter that is not available without a value.
fn counter(metric: &str, value: Option<f64>) -> Counter {
    Counter {
        metric: metric.to_owned(),
        unit: Unit::Cores,
        reading: value.map_or(Reading::Unavailable, |value| Reading::Valid {
            value: FiniteValue::new(value).expect("a finite value"),
        }),
    }
}

fn stream(space: &str, generation: u64) -> StreamKey {
    StreamKey {
        workspace: WorkspaceId::new(space).expect("a valid ID"),
        target: TargetId::new("t").expect("a valid ID"),
        generation: TargetGeneration::new(generation).expect("a valid generation"),
    }
}

/// Adds counters of the target `t` to the live ring.
pub(in crate::evidence) fn push(store: &EvidenceStore, space: &str, counters: Counters) {
    let payload = LivePayload::Counters(counters);
    let added = store.live().append(&stream(space, 1), payload);
    added.expect("the same generation");
}

/// Removes everything from the live ring with a message that does not fit.
fn evict(store: &EvidenceStore) {
    let mut large = counters(0, 1);
    large.counters[0].metric = "x".repeat(RING_BYTES);
    push(store, "w", large);
    let left = store.live().query(&LiveQuery {
        stream: &stream("w", 1),
        range: range(0, i64::MAX),
        after: None,
        limit: NonZeroUsize::MIN,
    });
    assert!(left.revision.is_none());
}

/// Returns the only member of the capture `w/c`.
fn member(store: &EvidenceStore) -> ManifestMember {
    let snapshot = store.capture(&workspace("w"), &capture("c"));
    snapshot.expect("a capture").manifest().members[0].clone()
}

#[test]
fn saved_counters_outlive_the_live_ring() {
    let place = Place::new();
    let (store, clock) = store_at(&place, new_disk(), 100 * SECOND);
    let at = |start, end| counters(start * SECOND, ((end - start) * SECOND) as u64);
    let lead_in = [at(39, 41), at(41, 60), at(80, 100)];
    push(&store, "w", at(30, 35));
    push(&store, "w", lead_in[0].clone());
    push(&store, "w", lead_in[1].clone());
    let lost = LivePayload::Gap(gap(4, 6));
    let added = store.live().append(&stream("w", 1), lost.clone());
    added.expect("a gap has no generation");
    push(&store, "w", lead_in[2].clone());
    // The same target in another workspace, and its next generation.
    push(&store, "other", at(60, 80));
    let mut next = at(60, 80);
    next.generation = stream("w", 2).generation;
    let added = store
        .live()
        .append(&stream("w", 2), LivePayload::Counters(next));
    added.expect("the same generation");

    let recording = store.begin(start("w", "c", &["t"])).expect("a new capture");
    evict(&store);
    let mut odd = at(100, 110);
    odd.counters = vec![
        counter("large", Some(1e300)),
        counter("small", Some(5e-324)),
        counter("zero", Some(-0.0)),
        counter("reset", None),
        counter("unavailable", None),
    ];
    odd.counters[3].reading = Reading::Reset;
    push(&store, "w", odd.clone());
    push(&store, "w", at(119, 125));
    push(&store, "w", at(125, 130));
    // The context ends with the recording of the worker and not at the time of this call.
    clock.monotonic.store(200 * SECOND, Ordering::Relaxed);
    let end = MemberEnd::Finished(Finished {
        end: anchor(120 * SECOND),
        ..complete("c")
    });
    assert_eq!(
        recording.finish(vec![end]).expect("an end"),
        CaptureState::Ready
    );
    evict(&store);
    drop(store);

    let store = store_on(&place, new_disk());
    let seconds = |start, end| range(start * SECOND, end * SECOND);
    let expected = Context {
        range: seconds(40, 120),
        missing: vec![seconds(60, 80), seconds(110, 119)],
    };
    assert_eq!(member(&store).context, Some(expected));

    let snapshot = store.capture(&workspace("w"), &capture("c"));
    let snapshot = snapshot.expect("a capture");
    let read = |range| {
        let blocks = snapshot.counters(0, range).expect("a member");
        let items: Vec<_> = blocks.flat_map(|block| block.expect("a block")).collect();
        // The text shows the sign of a zero and each bit of a number.
        format!("{items:?}")
    };
    let [first, second, third] = lead_in.map(LivePayload::Counters);
    let (odd, last) = (
        LivePayload::Counters(odd),
        LivePayload::Counters(at(119, 125)),
    );
    let all = [first, second, lost, third, odd.clone(), last];
    assert_eq!(read(range(0, i64::MAX)), format!("{all:?}"));
    assert_eq!(read(seconds(100, 119)), format!("{:?}", [odd]));

    let reader = place.reader();
    let sql = "SELECT metric, validity, value, unit, start_ns, duration_ns FROM metric
        WHERE start_ns = 100000000000 ORDER BY position";
    let mut statement = reader.prepare(sql).expect("the table exists");
    let rows = statement.query_map([], |row| {
        let time: (String, i64, i64) = (row.get(3)?, row.get(4)?, row.get(5)?);
        assert_eq!(time, ("cores".to_owned(), 100 * SECOND, 10 * SECOND));
        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
    });
    let rows: Result<Vec<(String, String, Option<f64>)>, _> = rows.expect("a query").collect();
    let row = |metric: &str, validity: &str, value| (metric.to_owned(), validity.to_owned(), value);
    let expected = [
        row("large", "valid", Some(1e300)),
        row("small", "valid", Some(5e-324)),
        row("zero", "valid", Some(0.0)),
        row("reset", "reset", None),
        row("unavailable", "unavailable", None),
    ];
    assert_eq!(rows.expect("valid rows"), expected);
}

#[test]
fn a_full_disk_loses_counters_but_not_samples() {
    for is_lead_in in [true, false] {
        let (place, disk) = (Place::new(), StopAt::nothing());
        let (store, clock) = store_at(&place, disk.clone(), 100 * SECOND);
        push(&store, "w", counters(40 * SECOND, 60 * SECOND as u64));
        disk.set(is_lead_in.then_some(WriteStep::WriteBlock));
        let mut recording = store.begin(start("w", "c", &["t"])).expect("a new capture");
        disk.set(None);
        saved(recording.append_dictionary(0, dictionary("c", 0..1)));
        saved(recording.append_samples(0, &samples("c", 10, &[0])));
        push(&store, "w", counters(100 * SECOND, 10 * SECOND as u64));
        // After a fault, the context ends now.
        clock.monotonic.store(110 * SECOND, Ordering::Relaxed);
        disk.set((!is_lead_in).then_some(WriteStep::WriteBlock));
        let end = MemberEnd::Faulted(FaultCode::TargetExited);
        let state = recording.finish(vec![end]).expect("an end");
        assert_eq!(state, CaptureState::Partial);

        let member = member(&store);
        let (first, last) = if is_lead_in { (40, 100) } else { (100, 110) };
        let expected = Context {
            range: range(40 * SECOND, 110 * SECOND),
            missing: vec![range(first * SECOND, last * SECOND)],
        };
        assert_eq!(member.context, Some(expected));
        assert_eq!(
            (member.lost_blocks, member.extent()),
            (1, Some(range(10, 11)))
        );
    }
}

#[test]
fn only_saved_counters_cover_the_time() {
    /// The start and the end, the saved intervals, and the missing parts.
    type Case = ((i64, i64), &'static [(i64, i64)], &'static [(i64, i64)]);
    let cases: [Case; 5] = [
        ((10, 20), &[], &[(10, 20)]),
        ((10, 20), &[(15, 18), (5, 12), (11, 16)], &[(18, 20)]),
        ((10, 20), &[(5, 30), (12, 13)], &[]),
        ((10, 20), &[(20, 25), (0, 10)], &[(10, 20)]),
        ((10, 5), &[(0, 30)], &[]),
    ];
    for ((start, end), saved, missing) in cases {
        let list = |list: &[(i64, i64)]| list.iter().map(|it| range(it.0, it.1)).collect();
        let time = |nanos| MonotonicNanos::new(nanos).expect("a valid time");
        let expected = Context {
            range: range(start, end.max(start)),
            missing: list(missing),
        };
        assert_eq!(Context::new(time(start), time(end), list(saved)), expected);
    }
    // The machine started less than a minute ago.
    let boot = MonotonicNanos::new(0).expect("a valid time");
    assert_eq!(lead_in(boot), boot);
}

#[test]
fn many_counters_need_more_blocks_and_fit_in_the_estimate() {
    let place = Place::new();
    let (store, _) = store_at(&place, new_disk(), 100);
    // The longest IDs need the most space in the database.
    let id = "x".repeat(64);
    for part in 0..5 {
        let mut large = counters(20 * part, 20);
        let names = (0..3500).map(|it| format!("{it:060}"));
        large.counters = names.map(|name| counter(&name, Some(0.1))).collect();
        if part == 2 {
            // No block can hold this name.
            large.counters = vec![counter(&"x".repeat(MAX_PAYLOAD_BYTES), None)];
        }
        push(&store, &id, large);
    }
    let recording = store.begin(start(&id, &id, &["t"])).expect("a new capture");
    let size = || -> u64 {
        let sizes = ["catalog.db", "catalog.db-wal"]
            .map(|file| fs::metadata(place.file(file)).expect("a file").len());
        sizes.iter().sum()
    };
    let before = size();
    let end = MemberEnd::Finished(complete(&id));
    let state = recording.finish(vec![end]).expect("an end");
    assert_eq!(state, CaptureState::Partial);
    let used = size() - before;

    let snapshot = store.capture(&workspace(&id), &capture(&id));
    let snapshot = snapshot.expect("a capture");
    let estimate = TRANSACTION_BYTES + index_bytes(snapshot.manifest());
    assert!(used <= estimate, "{used} bytes, not {estimate}");
    let member = &snapshot.manifest().members[0];
    let values: Vec<_> = member.blocks.iter().map(|it| it.header.samples).collect();
    assert_eq!((values, member.lost_blocks), (vec![7000, 7000], 1));
    let context = member.context.as_ref().expect("a context");
    assert_eq!(context.missing, [range(40, 60)]);
}

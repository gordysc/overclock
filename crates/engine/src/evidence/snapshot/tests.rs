//! Checks what a reader gets from good, damaged and foreign captures.

use std::fs;

use overclock_protocol::units::MonotonicNanos;

use super::*;
use crate::evidence::EvidenceStore;
use crate::evidence::block::MAX_BLOCK_BYTES;
use crate::evidence::catalog::tests::Place;
use crate::evidence::manifest::MemberEnd;
use crate::evidence::recording::tests::{
    capture, complete, dictionary, new_disk, samples, saved, start, store_on, workspace,
};

fn range(start: i64, end: i64) -> TimeRange {
    let time = |nanos| MonotonicNanos::new(nanos).expect("a valid time");
    TimeRange::new(time(start), time(end)).expect("a valid range")
}

const ALL: (i64, i64) = (0, i64::MAX);

/// Records one member with a dictionary block and one block for each list of sample times.
fn record(store: &EvidenceStore, space: &str, id: &str, blocks: &[(i64, &[u64])]) {
    let mut recording = store
        .begin(start(space, id, &["t"]))
        .expect("a new capture");
    saved(recording.append_dictionary(0, dictionary(id, 0..2)));
    for (start, offsets) in blocks {
        saved(recording.append_samples(0, &samples(id, *start, offsets)));
    }
    let end = MemberEnd::Finished(complete(id));
    recording.finish(vec![end]).expect("an end");
}

fn open(store: &EvidenceStore, space: &str, id: &str) -> Result<CaptureSnapshot, EvidenceError> {
    store.capture(&workspace(space), &capture(id))
}

/// Returns the time and the weight of each sample, or the sequence and the damage of a block.
fn read(
    snapshot: &CaptureSnapshot,
    (start, end): (i64, i64),
) -> Vec<Result<(i64, u64), (u64, Damage)>> {
    let blocks = snapshot.samples(0, range(start, end)).expect("a member");
    let mut result = Vec::new();
    for block in blocks {
        match block {
            Ok(block) => {
                let columns = [block.threads.len(), block.stacks.len(), block.weights.len()];
                assert_eq!(columns, [block.offsets_ns.len(); 3]);
                for (offset, weight) in block.offsets_ns.iter().zip(&block.weights) {
                    let time = block.start.get() + offset.get() as i64;
                    result.push(Ok((time, weight.get())));
                }
            }
            Err(damaged) => {
                assert!(damaged.extent.is_some());
                result.push(Err((damaged.sequence, damaged.reason)));
            }
        }
    }
    result
}

#[test]
fn a_range_gives_exactly_its_samples_after_a_restart() {
    let place = Place::new();
    let store = store_on(&place, new_disk());
    record(
        &store,
        "w",
        "c",
        &[(0, &[0, 10, 10, 20]), (30, &[0, 5]), (i64::MAX - 1, &[0])],
    );
    drop(store);

    let store = store_on(&place, new_disk());
    let snapshot = open(&store, "w", "c").expect("a capture");
    /// A range, and the time and the weight of each sample in it.
    type Case = ((i64, i64), &'static [(i64, u64)]);
    const LAST: i64 = i64::MAX - 1;
    let cases: [Case; 8] = [
        (
            ALL,
            &[
                (0, 1),
                (10, 2),
                (10, 3),
                (20, 4),
                (30, 1),
                (35, 2),
                (LAST, 1),
            ],
        ),
        ((10, 20), &[(10, 2), (10, 3)]),
        ((11, 21), &[(20, 4)]),
        ((20, 31), &[(20, 4), (30, 1)]),
        ((0, 1), &[(0, 1)]),
        ((11, 20), &[]),
        ((10, 10), &[]),
        ((21, 30), &[]),
    ];
    for (range, expected) in cases {
        let expected: Vec<_> = expected.iter().map(|sample| Ok(*sample)).collect();
        assert_eq!(read(&snapshot, range), expected, "{range:?}");
    }

    let parts: Result<Vec<_>, _> = snapshot.dictionary(0).expect("a member").collect();
    let parts = parts.expect("good blocks");
    let mut expected = dictionary("c", 0..2);
    for frame in &mut expected.frames {
        frame.module = Some("My.dll".to_owned());
    }
    assert_eq!(parts, [expected]);
    assert!(matches!(
        snapshot.samples(1, range(0, 1)).err(),
        Some(EvidenceError::NotFound)
    ));
    assert!(matches!(
        snapshot.dictionary(1).err(),
        Some(EvidenceError::NotFound)
    ));
}

#[test]
fn another_workspace_looks_like_an_unknown_capture() {
    let place = Place::new();
    let store = store_on(&place, new_disk());
    record(&store, "w", "c", &[(1, &[0])]);
    record(&store, "other", "c", &[(2, &[0])]);
    record(&store, "other", "private", &[(3, &[0])]);
    let recording = store
        .begin(start("other", "records", &["t"]))
        .expect("a new capture");

    let unknown = format!(
        "{:?}",
        open(&store, "w", "unknown").expect_err("no such capture")
    );
    assert_eq!(unknown, "NotFound");
    for id in ["private", "records", "C"] {
        let error = open(&store, "w", id).expect_err("not in this workspace");
        assert_eq!(format!("{error:?}"), unknown, "{id}");
    }
    // The same ID gives the data of each workspace.
    for (space, time) in [("w", 1), ("other", 2)] {
        let snapshot = open(&store, space, "c").expect("a capture");
        assert_eq!(snapshot.manifest().workspace, workspace(space));
        assert_eq!(read(&snapshot, ALL), [Ok((time, 1))]);
    }
    let ids = |space| {
        let captures = store.captures(&workspace(space), None, 10).expect("a list");
        captures
            .into_iter()
            .map(|it| it.capture_id.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids("w"), ["c"]);
    assert_eq!(ids("other"), ["records", "private", "c"]);
    assert_eq!(ids("unknown"), [""; 0]);
    drop(recording);
}

#[test]
fn a_damaged_block_is_named_and_the_others_still_come() {
    /// Damages the files of the capture `c`. The second path is the capture `other`.
    type Change = fn(&std::path::Path, &std::path::Path);
    let cases: [(Change, Damage); 4] = [
        (
            |c, _| fs::remove_file(c.join("0-000003.block")).expect("a file"),
            Damage::Missing,
        ),
        (
            |c, _| {
                let file = fs::read(c.join("0-000003.block")).expect("a file");
                fs::write(c.join("0-000003.block"), &file[..file.len() - 1]).expect("a file");
            },
            Damage::Corrupt,
        ),
        // This block is good, but it belongs to another capture.
        (
            |c, other| {
                let name = "0-000003.block";
                fs::copy(other.join(name), c.join(name)).expect("a copy");
            },
            Damage::Corrupt,
        ),
        (
            |c, _| {
                fs::write(c.join("0-000003.block"), vec![0; MAX_BLOCK_BYTES + 1]).expect("a file");
            },
            Damage::Corrupt,
        ),
    ];
    for (index, (change, damage)) in cases.into_iter().enumerate() {
        let place = Place::new();
        let store = store_on(&place, new_disk());
        for id in ["c", "other"] {
            record(&store, "w", id, &[(10, &[0]), (20, &[0]), (30, &[0])]);
        }
        let snapshot = open(&store, "w", "c").expect("a capture");
        change(&place.file("captures/w/c"), &place.file("captures/w/other"));
        let expected = [Ok((10, 1)), Err((3, damage)), Ok((30, 1))];
        assert_eq!(read(&snapshot, ALL), expected, "case {index}");

        fs::remove_file(place.file("captures/w/c/0-000001.block")).expect("a file");
        let parts: Vec<_> = snapshot.dictionary(0).expect("a member").collect();
        let damaged = DamagedBlock {
            member: 0,
            sequence: 1,
            extent: None,
            reason: Damage::Missing,
        };
        assert_eq!(parts, [Err(damaged)]);
    }
}

#[test]
fn only_the_committed_manifest_opens_a_capture() {
    let place = Place::new();
    let store = store_on(&place, new_disk());
    record(&store, "w", "c", &[(10, &[0])]);
    record(&store, "w", "other", &[(10, &[0])]);
    let path = place.file("captures/w/c/manifest-000001.json");
    let damage = || match open(&store, "w", "c") {
        Err(EvidenceError::Damaged(damage)) => damage,
        other => panic!("{other:?}"),
    };
    fs::copy(place.file("captures/w/other/manifest-000001.json"), &path).expect("a copy");
    assert_eq!(damage(), Damage::Corrupt);
    fs::remove_file(&path).expect("a file");
    assert_eq!(damage(), Damage::Missing);

    let recording = store
        .begin(start("w", "new", &["t"]))
        .expect("a new capture");
    let state = |id| match open(&store, "w", id) {
        Err(EvidenceError::NotCommitted(state)) => state,
        other => panic!("{other:?}"),
    };
    assert_eq!(state("new"), CaptureState::Recording);
    let fault = overclock_protocol::worker::FaultCode::TargetExited;
    recording
        .finish(vec![MemberEnd::Faulted(fault)])
        .expect("an end");
    assert_eq!(state("new"), CaptureState::Failed);
}

/// All blocks outside of the range are damaged, so a read of one of them shows in the result.
#[test]
fn a_short_range_reads_only_its_blocks() {
    const SECOND: i64 = 1_000_000_000;
    let place = Place::new();
    let store = store_on(&place, new_disk());
    let blocks: Vec<(i64, &[u64])> = (0..200).map(|it| (it * SECOND / 4, &[0, 1][..])).collect();
    record(&store, "w", "c", &blocks);
    // Block 1 is the dictionary, so the blocks of second 10 start at 42.
    for sequence in (2..=201).filter(|sequence| !(42..46).contains(sequence)) {
        let path = place.file(&format!("captures/w/c/0-{sequence:06}.block"));
        fs::write(path, "damaged").expect("a file");
    }
    let snapshot = open(&store, "w", "c").expect("a capture");
    let found = read(&snapshot, (10 * SECOND, 11 * SECOND));
    assert_eq!(found.len(), 8);
    assert!(found.iter().all(Result::is_ok), "{found:?}");
    assert_eq!(
        read(&snapshot, ALL).iter().filter(|it| it.is_err()).count(),
        196
    );
}

#[test]
fn a_list_of_captures_has_pages_from_new_to_old() {
    let place = Place::new();
    let store = store_on(&place, new_disk());
    for id in ["a", "b", "c", "d", "e"] {
        record(&store, "w", id, &[(10, &[0])]);
    }
    // Two captures of one moment must not hide each other at the end of a page.
    let same_time = store
        .catalog
        .write(crate::evidence::WriteStep::Transaction, |it| {
            let sql =
                "UPDATE capture SET requested_utc_ns = -1 WHERE capture_id IN ('b', 'c', 'd')";
            Ok(it.execute(sql, [])?)
        });
    assert_eq!(same_time.expect("an update"), 3);
    let all = store
        .captures(&workspace("w"), None, usize::MAX)
        .expect("a list");
    let ids: Vec<_> = all.iter().map(|it| it.capture_id.as_str()).collect();
    assert_eq!(ids, ["e", "d", "c", "b", "a"]);
    assert!(
        all.iter()
            .all(|it| it.state == CaptureState::Ready && it.finished.is_some())
    );
    for limit in 1..=5 {
        let mut joined: Vec<CaptureSummary> = Vec::new();
        loop {
            let after = joined.last().map(|it| (it.requested, &it.capture_id));
            let page = store
                .captures(&workspace("w"), after, limit)
                .expect("a page");
            assert!(page.len() <= limit);
            if page.is_empty() {
                break;
            }
            joined.extend(page);
            assert!(
                joined.len() <= all.len(),
                "pages of {limit} repeat a capture"
            );
        }
        assert_eq!(joined, all, "pages of {limit}");
    }
}

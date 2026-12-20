//! Checks what a recording leaves on the disk after each kind of end.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::thread;
use std::time::Instant;

use overclock_protocol::ids::{RuntimeCookie, TargetId};
use overclock_protocol::sequence::{Sequence, SequenceRange};
use overclock_protocol::units::{Count, Unit};
use overclock_protocol::worker::{
    ClockAnchor, FaultCode, Finished, Frame, GapReason, Outcome, ThreadId,
};

use super::*;
use crate::evidence::catalog::tests::{Event, FakeDisk, Place, RESERVE, THREE_VERSIONS, mode};
use crate::evidence::catalog::{MIGRATIONS, TRANSACTION_BYTES};
use crate::evidence::context::tests::{counters, push};
use crate::evidence::recovery::tests::check_restart;
use crate::evidence::{Disk, EvidenceStore, LiveLimits, StoreOptions};

/// The size of the live ring of a test.
pub(in crate::evidence) const RING_BYTES: usize = 8 * 1024 * 1024;

/// A clock whose UTC time starts before 1970 and adds one nanosecond for each call.
#[derive(Debug)]
pub(in crate::evidence) struct TestClock {
    /// The next UTC time.
    utc: AtomicI64,
    /// The monotonic time, which only a test moves.
    pub monotonic: AtomicI64,
}

impl Clock for TestClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn utc(&self) -> UtcNanos {
        UtcNanos::new(self.utc.fetch_add(1, Ordering::Relaxed)).expect("a valid time")
    }

    fn monotonic(&self) -> MonotonicNanos {
        MonotonicNanos::new(self.monotonic.load(Ordering::Relaxed)).expect("a valid time")
    }
}

/// Opens a store, also to recover the captures in it.
pub(in crate::evidence) fn store_on(place: &Place, disk: Arc<dyn Disk>) -> EvidenceStore {
    store_at(place, disk, 0).0
}

/// Opens a store with a monotonic time and a live ring of 8 MiB.
pub(in crate::evidence) fn store_at(
    place: &Place,
    disk: Arc<dyn Disk>,
    monotonic: i64,
) -> (EvidenceStore, Arc<TestClock>) {
    let clock = Arc::new(TestClock {
        utc: AtomicI64::new(-3),
        monotonic: AtomicI64::new(monotonic),
    });
    let options = StoreOptions {
        reserve_bytes: RESERVE,
        disk,
        clock: clock.clone(),
        live_limits: LiveLimits {
            max_bytes: RING_BYTES,
            ..LiveLimits::default()
        },
    };
    let data = place.acquire().expect("no writer");
    let store = EvidenceStore::open(data, options).expect("a store");
    (store, clock)
}

pub(in crate::evidence) fn new_disk() -> Arc<FakeDisk> {
    FakeDisk::failing(u64::MAX, 0..0, ErrorKind::Other)
}

pub(in crate::evidence) fn workspace(id: &str) -> WorkspaceId {
    WorkspaceId::new(id).expect("a valid ID")
}

pub(in crate::evidence) fn capture(id: &str) -> CaptureId {
    CaptureId::new(id).expect("a valid ID")
}

fn nanos(value: u64) -> RelativeNanos {
    RelativeNanos::new(value).expect("a valid duration")
}

pub(in crate::evidence) fn anchor(monotonic: i64) -> ClockAnchor {
    ClockAnchor {
        monotonic: MonotonicNanos::new(monotonic).expect("a valid time"),
        utc: UtcNanos::new(-monotonic).expect("a valid time"),
        uncertainty_ns: nanos(5),
    }
}

/// A capture with one member for each target.
pub(in crate::evidence) fn start(space: &str, id: &str, targets: &[&str]) -> CaptureStart {
    let bound = |target: &&str| Bound {
        target_id: TargetId::new(*target).expect("a valid ID"),
        generation: TargetGeneration::MIN,
        runtime_version: "11.0.0-rc.1+abc".to_owned(),
        runtime_cookie: RuntimeCookie::new("secret-cookie").expect("a valid cookie"),
        anchor: anchor(0),
    };
    CaptureStart {
        workspace: workspace(space),
        capture_id: capture(id),
        preset: "managed-samples".to_owned(),
        duration_limit: nanos(15_000_000_000),
        worker_version: ProtocolVersion { major: 1, minor: 2 },
        members: targets.iter().map(bound).collect(),
    }
}

/// A dictionary in which each of `ids` is a frame and a stack below the one before it.
pub(in crate::evidence) fn dictionary(id: &str, ids: std::ops::Range<u64>) -> Dictionary {
    let frame = |id| FrameId::new(id).expect("a valid ID");
    let stack = |id| StackId::new(id).expect("a valid ID");
    Dictionary {
        generation: TargetGeneration::MIN,
        capture_id: capture(id),
        frames: ids
            .clone()
            .map(|id| Frame {
                id: frame(id),
                method: Some(format!("Method{id}")),
                module: Some("/home/secret-user/app/My.dll".to_owned()),
                module_version: None,
                method_token: None,
            })
            .collect(),
        stacks: ids
            .map(|id| Stack {
                id: stack(id),
                parent: id.checked_sub(1).map(stack),
                frame: frame(id),
            })
            .collect(),
    }
}

/// Samples of stack 0 at `offsets` from `start`. The thread and the weight show the position.
pub(in crate::evidence) fn samples(id: &str, start: i64, offsets: &[u64]) -> SampleBlock {
    let positions = || 0..offsets.len() as u64;
    SampleBlock {
        generation: TargetGeneration::MIN,
        capture_id: capture(id),
        start: MonotonicNanos::new(start).expect("a valid time"),
        weight_unit: Unit::Count,
        offsets_ns: offsets.iter().map(|offset| nanos(*offset)).collect(),
        threads: positions()
            .map(|it| ThreadId::new(it).expect("a valid ID"))
            .collect(),
        stacks: vec![StackId::MIN; offsets.len()],
        weights: positions()
            .map(|it| Count::new(it + 1).expect("a count"))
            .collect(),
    }
}

/// The end of a session without a loss.
pub(in crate::evidence) fn complete(id: &str) -> Finished {
    Finished {
        generation: TargetGeneration::MIN,
        session: Session::Capture {
            capture_id: capture(id),
        },
        outcome: Outcome::Complete,
        start: anchor(1),
        end: anchor(100),
        events_lost: None,
    }
}

pub(in crate::evidence) fn gap(first: u64, last: u64) -> Gap {
    let sequence = |value| Sequence::new(value).expect("a valid sequence");
    Gap {
        missing: SequenceRange {
            first: sequence(first),
            last: sequence(last),
        },
        reason: GapReason::QueueFull,
    }
}

/// Saves a message that the disk has space for.
pub(in crate::evidence) fn saved(result: Result<Appended, EvidenceError>) {
    assert_eq!(result.expect("a valid message"), Appended::Saved);
}

/// Records one member with a dictionary and two sample blocks, between two blocks with the counters
/// of the live ring. A failed message does not stop it.
pub(in crate::evidence) fn record(
    store: &EvidenceStore,
    space: &str,
    id: &str,
    has_counters: bool,
) -> Result<CaptureState, EvidenceError> {
    if has_counters {
        push(store, space, counters(1, 5));
    }
    let mut recording = store.begin(start(space, id, &["t"]))?;
    if has_counters {
        push(store, space, counters(20, 5));
    }
    recording.scratch_dir()?;
    let _ = recording.append_dictionary(0, dictionary(id, 0..3));
    let _ = recording.append_samples(0, &samples(id, 10, &[0, 5]));
    let _ = recording.append_samples(0, &samples(id, 20, &[0, 5]));
    recording.finish(vec![MemberEnd::Finished(complete(id))])
}

/// Reads the state of a capture and makes sure that the files agree with it.
pub(in crate::evidence) fn state_on_disk(
    place: &Place,
    space: &str,
    id: &str,
) -> Option<(CaptureState, Option<Manifest>)> {
    let reader = place.reader();
    let sql = "SELECT state, manifest_sha256, (SELECT count(*) FROM block AS b
            WHERE b.workspace_id = c.workspace_id AND b.capture_id = c.capture_id)
        FROM capture AS c WHERE workspace_id = ?1 AND capture_id = ?2";
    let row = reader.query_row(sql, [space, id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<[u8; 32]>>(1)?,
            row.get::<_, i64>(2)?,
        ))
    });
    let staging = place.file(&format!("staging/{space}/{id}"));
    let captured = place.file(&format!("captures/{space}/{id}"));
    let Ok((state, hash, indexed)) = row else {
        assert!(!captured.exists(), "files without a row");
        return None;
    };
    let state = CaptureState::from_name(&state).expect("a known state");
    let manifest = hash.map(|hash| {
        assert!(!staging.exists(), "{state:?}");
        let content = fs::read(captured.join("manifest-000001.json")).expect("a manifest");
        assert_eq!(sha256(&content), hash);
        let manifest = manifest::decode(&content).expect("a valid manifest");
        assert_eq!(manifest.state, state);
        let blocks: Vec<_> = manifest.members.iter().flat_map(|it| &it.blocks).collect();
        for entry in &blocks {
            let file = fs::read(captured.join(entry.header.file_name())).expect("a block");
            let (found, _) = block::decode(&manifest.key(), &file).expect("a complete block");
            assert_eq!(&found, *entry);
        }
        assert_eq!(blocks.len() as i64, indexed);
        let context = blocks.iter().map(|it| &it.header);
        let context = context.filter(|header| header.kind == BlockKind::Context);
        let sql = "SELECT count(*) FROM metric WHERE workspace_id = ?1 AND capture_id = ?2";
        let metrics: i64 = reader
            .query_row(sql, [space, id], |row| row.get(0))
            .expect("a count");
        assert_eq!(context.map(|it| it.samples).sum::<usize>() as i64, metrics);
        manifest
    });
    match state {
        CaptureState::Recording => assert!(staging.exists() != captured.exists(), "one place"),
        CaptureState::Failed => assert!(!captured.exists()),
        _ => assert!(manifest.is_some(), "{state:?} without a manifest"),
    }
    Some((state, manifest))
}

/// Returns the paths of all files below `directory`.
pub(in crate::evidence) fn files_below(directory: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(directory).expect("a directory");
    let paths = entries.map(|entry| entry.expect("an entry").path());
    let below = |path: PathBuf| {
        if path.is_dir() {
            files_below(&path)
        } else {
            vec![path]
        }
    };
    paths.flat_map(below).collect()
}

#[test]
fn a_failure_at_each_step_leaves_a_complete_result_or_a_recording() {
    for kind in [ErrorKind::StorageFull, ErrorKind::Other] {
        // The counters survive a lost dictionary, so only the other captures can fail.
        let has_counters = kind == ErrorKind::Other;
        // A single failure, and a disk that never works again.
        for forever in [false, true] {
            let (mut call, mut states) = (0, Vec::new());
            loop {
                let place = Place::new();
                drop(store_on(&place, new_disk()));
                let end = if forever { usize::MAX } else { call + 1 };
                let disk = FakeDisk::failing(u64::MAX, call..end, kind);
                let result = record(&store_on(&place, disk.clone()), "w", "c", has_counters);
                let case = format!("{kind} at call {call}, forever: {forever}: {result:?}");
                drop(place.open(MIGRATIONS).expect("the catalog opens again"));
                let found = state_on_disk(&place, "w", "c").map(|(state, _)| state);
                let recovered = check_restart(&place, "w", "c", &case);
                if disk.take_events().len() <= call {
                    assert_eq!(found, Some(CaptureState::Ready), "{case}");
                    break;
                }
                assert_eq!(found.is_some(), recovered.is_some(), "{case}");
                match result {
                    Ok(state) => {
                        assert_eq!(found, Some(state), "{case}");
                        assert_ne!(state, CaptureState::Ready, "{case}");
                    }
                    Err(_) => {
                        assert!(
                            matches!(found, None | Some(CaptureState::Recording)),
                            "{case}"
                        );
                    }
                }
                states.push(found);
                call += 1;
            }
            use CaptureState::{Failed, Partial, Recording};
            for state in [None, Some(Recording)] {
                assert!(states.contains(&state), "{states:?}");
            }
            let failed = states.contains(&Some(Failed));
            assert_eq!(failed, !forever && !has_counters, "{states:?}");
            assert!(forever || states.contains(&Some(Partial)), "{states:?}");
        }
    }
}

#[test]
fn the_end_goes_to_the_disk_before_the_commit() {
    let (place, disk) = (Place::new(), new_disk());
    let store = store_on(&place, disk.clone());
    let mut recording = store.begin(start("w", "c", &["t"])).expect("a new capture");
    saved(recording.append_dictionary(0, dictionary("c", 0..1)));
    let begin = disk.take_events();
    let transactions = begin
        .iter()
        .filter(|it| **it == Event::Before(WriteStep::Transaction));
    // The catalog needs its migrations and the capture one transaction.
    assert_eq!(transactions.count(), MIGRATIONS.len() + 1);

    recording
        .finish(vec![MemberEnd::Finished(complete("c"))])
        .expect("an end");
    let mut events = disk.take_events();
    for event in &mut events {
        if let Event::Sync(_, names) = event {
            names.sort();
        }
    }
    let sync = |entry: &str, names: &[&str]| {
        let names = names.iter().map(|&name| name.to_owned()).collect();
        Event::Sync(place.file(entry), names)
    };
    let expected = [
        Event::Before(WriteStep::RemoveFiles),
        Event::Before(WriteStep::WriteManifest),
        sync("staging/w/c/manifest-000001.json.tmp", &["content"]),
        Event::Before(WriteStep::WriteManifest),
        sync("staging/w/c", &["0-000001.block", "manifest-000001.json"]),
        Event::Before(WriteStep::MoveCapture),
        sync("captures/w", &["c"]),
        sync("staging/w", &[]),
        Event::Before(WriteStep::CommitCapture),
    ];
    assert_eq!(events, expected);
}

#[test]
fn a_full_disk_loses_blocks_but_not_the_capture() {
    let (place, disk) = (Place::new(), new_disk());
    let store = store_on(&place, disk.clone());
    let space = |bytes| disk.available.store(bytes, Ordering::Relaxed);

    space(RESERVE - 1);
    let refused = store.begin(start("w", "other", &["t"]));
    assert!(
        matches!(refused, Err(EvidenceError::LowDisk)),
        "{refused:?}"
    );
    assert!(state_on_disk(&place, "w", "other").is_none());

    // The commit has exactly the space for its two blocks without the reserve, or one byte less, or
    // not even the manifest has space.
    let needed = TRANSACTION_BYTES + 2 * ROW_BYTES;
    for (id, left, is_enough) in [
        ("reserve", needed, true),
        ("commit", needed - 1, false),
        ("full", 100, false),
    ] {
        space(u64::MAX);
        let mut recording = store.begin(start(id, id, &["t"])).expect("a new capture");
        saved(recording.append_dictionary(0, dictionary(id, 0..1)));
        saved(recording.append_samples(0, &samples(id, 10, &[0])));
        space(RESERVE - 1);
        let lost = [
            recording.append_samples(0, &samples(id, 20, &[0])),
            recording.append_dictionary(0, dictionary(id, 1..2)),
        ];
        space(u64::MAX);
        // The lost dictionary has this stack, so the worker did nothing wrong.
        let mut later = samples(id, 30, &[0]);
        later.stacks = vec![StackId::new(1).expect("a valid ID")];
        let later = recording.append_samples(0, &later);
        for result in lost.into_iter().chain([later]) {
            assert_eq!(result.expect("a loss is not an error"), Appended::Lost);
        }

        space(left);
        let result = recording.finish(vec![MemberEnd::Finished(complete(id))]);
        let (state, saved) = state_on_disk(&place, id, id).expect("a row");
        if is_enough {
            assert_eq!(
                result.expect("the reserve is enough"),
                CaptureState::Partial
            );
            let member = &saved.expect("a manifest").members[0];
            assert_eq!((member.lost_blocks, member.blocks.len()), (3, 2));
        } else {
            assert!(matches!(result, Err(EvidenceError::LowDisk)), "{result:?}");
            assert_eq!(state, CaptureState::Recording);
        }
    }
}

#[test]
fn a_failed_capture_commits_before_its_files_go() {
    let run = |disk: Arc<FakeDisk>| {
        let place = Place::new();
        let store = store_on(&place, disk.clone());
        let mut recording = store.begin(start("w", "c", &["t"])).expect("a new capture");
        saved(recording.append_dictionary(0, dictionary("c", 0..1)));
        let result = recording.finish(vec![MemberEnd::Faulted(FaultCode::TargetExited)]);
        assert_eq!(result.expect("an end"), CaptureState::Failed);
        let (state, _) = state_on_disk(&place, "w", "c").expect("a row");
        assert_eq!(state, CaptureState::Failed);
        (place.file("staging/w/c").exists(), disk.take_events())
    };
    let (has_files, events) = run(new_disk());
    assert!(!has_files);
    let end = [WriteStep::CommitCapture, WriteStep::RemoveFiles].map(Event::Before);
    assert!(events.ends_with(&end), "{events:?}");

    let removal = events.len() - 1;
    let disk = FakeDisk::failing(u64::MAX, removal..removal + 1, ErrorKind::Other);
    assert!(run(disk).0, "the files stay for the next start");
}

#[test]
fn the_state_shows_each_known_loss() {
    use CaptureState::{Failed, Partial, Ready};
    let count = |value| Some(Count::new(value).expect("a count"));
    let end = |outcome, events_lost| {
        MemberEnd::Finished(Finished {
            outcome,
            events_lost,
            ..complete("c")
        })
    };
    let fault = || MemberEnd::Faulted(FaultCode::SessionBusy);
    let cases = [
        // the end of the member, has samples, has a gap, state
        (end(Outcome::Complete, None), true, false, Ready),
        (end(Outcome::Complete, count(0)), false, false, Ready),
        (end(Outcome::Complete, count(1)), true, false, Partial),
        (end(Outcome::Partial, None), true, false, Partial),
        (end(Outcome::Complete, None), true, true, Partial),
        (end(Outcome::Complete, None), false, true, Failed),
        (fault(), true, false, Partial),
        (fault(), false, false, Failed),
    ];
    for (index, (end, has_samples, has_gap, expected)) in cases.into_iter().enumerate() {
        let place = Place::new();
        let store = store_on(&place, new_disk());
        let mut recording = store
            .begin(start("w", "c", &["t", "T"]))
            .expect("a new capture");
        saved(recording.append_dictionary(0, dictionary("c", 0..1)));
        if has_samples {
            saved(recording.append_samples(0, &samples("c", 10, &[0, 5])));
        }
        if has_gap {
            recording.record_gap(0, gap(4, 6)).expect("a valid gap");
        }
        let ends = vec![end.clone(), MemberEnd::Finished(complete("c"))];
        assert_eq!(
            recording.finish(ends).expect("an end"),
            expected,
            "case {index}"
        );

        let (state, manifest) = state_on_disk(&place, "w", "c").expect("a row");
        assert_eq!(state, expected, "case {index}");
        let Some(manifest) = manifest else { continue };
        let member = &manifest.members[0];
        assert_eq!(member.end, end, "an unknown loss stays unknown");
        assert_eq!(member.dropped_messages, Some(if has_gap { 3 } else { 0 }));
        let extent = member.extent().map(|it| (it.start().get(), it.end().get()));
        assert_eq!(extent, has_samples.then_some((10, 16)));
    }
}

#[test]
fn a_message_that_breaks_a_rule_is_refused_and_counted() {
    /// Sends one message that is not valid.
    type Send = fn(&mut Recording) -> Result<Appended, EvidenceError>;
    let cases: [(&str, Send); 13] = [
        ("another capture", |it| {
            it.append_samples(0, &samples("C", 10, &[0]))
        }),
        ("another generation", |it| {
            let mut block = samples("c", 10, &[0]);
            block.generation = TargetGeneration::MAX;
            it.append_samples(0, &block)
        }),
        ("another capture's dictionary", |it| {
            it.append_dictionary(0, dictionary("C", 1..2))
        }),
        ("columns", |it| {
            let mut block = samples("c", 10, &[0, 1]);
            block.weights.pop();
            it.append_samples(0, &block)
        }),
        ("unknown stack", |it| {
            let mut block = samples("c", 10, &[0]);
            block.stacks = vec![StackId::MAX];
            it.append_samples(0, &block)
        }),
        ("stack of another member", |it| {
            it.append_samples(1, &samples("c", 10, &[0]))
        }),
        ("repeated frame", |it| {
            let mut dictionary = dictionary("c", 0..1);
            dictionary.stacks.clear();
            it.append_dictionary(0, dictionary)
        }),
        ("repeated stack", |it| {
            let mut dictionary = dictionary("c", 0..1);
            dictionary.frames.clear();
            it.append_dictionary(0, dictionary)
        }),
        ("unknown parent", |it| {
            it.append_dictionary(0, dictionary("c", 5..6))
        }),
        ("unknown frame", |it| {
            let mut dictionary = dictionary("c", 1..2);
            dictionary.frames.clear();
            it.append_dictionary(0, dictionary)
        }),
        ("repeated frame in one message", |it| {
            let mut dictionary = dictionary("c", 1..2);
            dictionary.stacks.clear();
            dictionary.frames.push(dictionary.frames[0].clone());
            it.append_dictionary(0, dictionary)
        }),
        ("too many blocks", |it| {
            it.members[0].last_sequence = MAX_BLOCKS;
            it.append_samples(0, &samples("c", 10, &[0]))
        }),
        ("too many entries", |it| {
            let ids = (1..MAX_DICTIONARY_ENTRIES as u64).map(StackId::new);
            it.members[0]
                .stacks
                .extend(ids.map(|id| id.expect("a valid ID")));
            let mut dictionary = dictionary("c", 1..2);
            dictionary.stacks.clear();
            it.append_dictionary(0, dictionary)
        }),
    ];
    let place = Place::new();
    let store = store_on(&place, new_disk());
    for (index, (name, send)) in cases.into_iter().enumerate() {
        // The IDs of the messages are fixed, so each case has its own workspace.
        let space = format!("w{index}");
        let mut recording = store
            .begin(start(&space, "c", &["t", "u"]))
            .expect("a new capture");
        saved(recording.append_dictionary(0, dictionary("c", 0..1)));
        let result = send(&mut recording);
        assert!(
            matches!(result, Err(EvidenceError::Invalid(_))),
            "{name}: {result:?}"
        );
        recording.members[0].last_sequence = 2;
        saved(recording.append_samples(0, &samples("c", 10, &[0])));
        let ends = vec![MemberEnd::Finished(complete("c")); 2];
        assert_eq!(
            recording.finish(ends).expect("an end"),
            CaptureState::Partial,
            "{name}"
        );
    }

    let mut recording = store.begin(start("w", "c", &["t"])).expect("a new capture");
    let missing = recording.append_samples(1, &samples("c", 10, &[0]));
    assert!(
        matches!(missing, Err(EvidenceError::NotFound)),
        "{missing:?}"
    );
    assert!(recording.record_gap(0, gap(2, 1)).is_err());
    let watch = Finished {
        session: Session::Watch,
        ..complete("c")
    };
    assert!(recording.finish(vec![MemberEnd::Finished(watch)]).is_err());
    let (state, _) = state_on_disk(&place, "w", "c").expect("a row");
    assert_eq!(state, CaptureState::Recording);
}

#[test]
fn a_start_that_breaks_a_rule_leaves_nothing() {
    let place = Place::new();
    let store = store_on(&place, new_disk());
    let mut path = start("w", "c", &["t"]);
    path.members[0].runtime_version = "/home/secret-user/runtime".to_owned();
    let mut long = start("w", "c", &["t"]);
    long.preset = "x".repeat(65);
    let names: Vec<String> = (0..=MAX_MEMBERS).map(|it| format!("t{it}")).collect();
    let many = start(
        "w",
        "c",
        &names.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    let cases = [
        many,
        start("w", "c", &[]),
        start("w", "c", &["t", "t"]),
        path,
        long,
    ];
    for case in cases {
        let result = store.begin(case.clone());
        assert!(matches!(result, Err(EvidenceError::Invalid(_))), "{case:?}");
    }
    assert!(state_on_disk(&place, "w", "c").is_none());

    // An ID is used while the capture records, and also after its end.
    let recording = store.begin(start("w", "c", &["t"])).expect("a new capture");
    let again = || store.begin(start("w", "c", &["t"]));
    assert!(matches!(again(), Err(EvidenceError::AlreadyExists)));
    recording
        .finish(vec![MemberEnd::Finished(complete("c"))])
        .expect("an end");
    assert!(matches!(again(), Err(EvidenceError::AlreadyExists)));
    let (state, _) = state_on_disk(&place, "w", "c").expect("a row");
    assert_eq!(state, CaptureState::Ready);

    drop(store);
    drop(place.open(THREE_VERSIONS).expect("a newer catalog"));
    let newer = store_on(&place, new_disk()).begin(start("w", "new", &["t"]));
    assert!(matches!(newer, Err(EvidenceError::ReadOnly)), "{newer:?}");
}

#[test]
fn a_failed_start_can_run_again() {
    let mut call = 0;
    loop {
        let place = Place::new();
        drop(store_on(&place, new_disk()));
        let disk = FakeDisk::failing(u64::MAX, call..call + 1, ErrorKind::Other);
        let store = store_on(&place, disk);
        let begin = || store.begin(start("w", "c", &["t"]));
        if begin().is_ok() {
            break;
        }
        assert!(state_on_disk(&place, "w", "c").is_none(), "call {call}");
        let again = begin().map(drop);
        assert!(again.is_ok(), "call {call}: {again:?}");
        call += 1;
    }
    // Three directories, each with a check and a sync, and one transaction.
    assert_eq!(call, 7);
}

#[test]
fn parallel_recordings_do_not_mix() {
    const BLOCKS: u32 = 10;
    let place = Place::new();
    let store = store_on(&place, new_disk());
    let long = "x".repeat(64);
    // The IDs differ only in the workspace or in the case.
    let captures = [("w", "c"), ("w", "C"), ("W", "c"), (&long, &long)];
    let time = |index: usize, member: usize, block: u32| {
        (index * 1_000_000 + member * 1000) as i64 + i64::from(block)
    };
    thread::scope(|scope| {
        for (index, (space, id)) in captures.into_iter().enumerate() {
            let store = &store;
            scope.spawn(move || {
                let mut recording = store
                    .begin(start(space, id, &["t", "T"]))
                    .expect("a capture");
                for member in 0..2 {
                    saved(recording.append_dictionary(member, dictionary(id, 0..1)));
                }
                for (block, member) in (0..BLOCKS).flat_map(|block| [(block, 0), (block, 1)]) {
                    let samples = samples(id, time(index, member, block), &[0]);
                    saved(recording.append_samples(member, &samples));
                }
                let ends = vec![MemberEnd::Finished(complete(id)); 2];
                assert_eq!(recording.finish(ends).expect("an end"), CaptureState::Ready);
            });
        }
    });
    for (index, (space, id)) in captures.into_iter().enumerate() {
        let (_, manifest) = state_on_disk(&place, space, id).expect("a row");
        for (member, facts) in manifest.expect("a manifest").members.iter().enumerate() {
            let extents = facts.blocks.iter().filter_map(|block| block.header.extent);
            let starts: Vec<i64> = extents.map(|extent| extent.start().get()).collect();
            let expected: Vec<i64> = (0..BLOCKS)
                .map(|block| time(index, member, block))
                .collect();
            assert_eq!(starts, expected, "{space}/{id} member {member}");
        }
    }
}

#[test]
fn no_file_has_a_private_path_or_is_open_to_others() {
    let place = Place::new();
    let store = store_on(&place, new_disk());
    let mut recording = store.begin(start("w", "c", &["t"])).expect("a new capture");
    let scratch = recording.scratch_dir().expect("a directory");
    assert_eq!(mode(&scratch), 0o700);
    fs::write(scratch.join("trace.nettrace"), "secret-user").expect("a free name");
    let mut windows = dictionary("c", 0..1);
    windows.frames[0].module = Some(r"C:\Users\secret-user\Other.dll".to_owned());
    saved(recording.append_dictionary(0, windows));
    saved(recording.append_dictionary(0, dictionary("c", 1..3)));
    saved(recording.append_samples(0, &samples("c", 10, &[0])));
    recording
        .finish(vec![MemberEnd::Finished(complete("c"))])
        .expect("an end");

    let mut content = String::new();
    for path in files_below(&place.root()) {
        assert_eq!(mode(&path), 0o600, "{}", path.display());
        let file = fs::read(&path).expect("a file");
        content += &String::from_utf8_lossy(&file);
        if let Ok((_, raw)) = block::decode(&start("w", "c", &[]).key(), &file) {
            content += &String::from_utf8_lossy(&raw);
        }
    }
    assert!(!content.contains("secret-user") && !content.contains("secret-cookie"));
    assert!(content.contains(r#""Other.dll""#) && content.contains(r#""My.dll""#));
}

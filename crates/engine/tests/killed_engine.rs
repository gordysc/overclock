//! Kills a real process that records, and then opens its data directory.
//!
//! This test has its own binary. A new process holds a copy of every open file until it starts its
//! program, so the writer lock of another test in the same binary could stay in use.

use std::io::{self, BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::{env, fs};

use overclock_engine::evidence::{
    Appended, CaptureStart, CaptureState, DataDirectory, EvidenceStore, MemberEnd, StoreOptions,
    TimeRange,
};
use overclock_protocol::ids::{CaptureId, RuntimeCookie, TargetId, WorkspaceId};
use overclock_protocol::units::{
    Count, MonotonicNanos, RelativeNanos, TargetGeneration, Unit, UtcNanos,
};
use overclock_protocol::version::ProtocolVersion;
use overclock_protocol::worker::{
    Bound, ClockAnchor, Dictionary, Frame, FrameId, SampleBlock, Stack, StackId, ThreadId,
};

/// Gives the data directory to the child process.
const DIRECTORY: &str = "OVERCLOCK_KILLED_ENGINE_TEST_DIRECTORY";

/// The saved blocks that the parent waits for.
const REPORTS: usize = 20;

fn ids() -> (WorkspaceId, CaptureId) {
    let workspace = WorkspaceId::new("w").expect("a valid ID");
    (workspace, CaptureId::new("c").expect("a valid ID"))
}

fn time(nanos: i64) -> MonotonicNanos {
    MonotonicNanos::new(nanos).expect("a valid time")
}

fn open(path: &Path) -> EvidenceStore {
    let data = DataDirectory::acquire(path).expect("a lock file");
    let options = StoreOptions {
        // The test does not depend on the free space of the machine.
        reserve_bytes: 0,
        ..StoreOptions::default()
    };
    EvidenceStore::open(data.expect("no writer"), options).expect("a store")
}

/// A capture with one member.
fn start() -> CaptureStart {
    let (workspace, capture_id) = ids();
    let no_time = RelativeNanos::new(0).expect("a valid duration");
    CaptureStart {
        workspace,
        capture_id,
        preset: "managed-samples".to_owned(),
        duration_limit: no_time,
        worker_version: ProtocolVersion { major: 1, minor: 0 },
        members: vec![Bound {
            target_id: TargetId::new("t").expect("a valid ID"),
            generation: TargetGeneration::MIN,
            runtime_version: "11.0.0".to_owned(),
            runtime_cookie: RuntimeCookie::new("cookie").expect("a valid cookie"),
            anchor: ClockAnchor {
                monotonic: time(0),
                utc: UtcNanos::new(0).expect("a valid time"),
                uncertainty_ns: no_time,
            },
        }],
    }
}

/// A dictionary with one frame and one stack.
fn dictionary() -> Dictionary {
    Dictionary {
        generation: TargetGeneration::MIN,
        capture_id: ids().1,
        frames: vec![Frame {
            id: FrameId::MIN,
            method: None,
            module: None,
            module_version: None,
            method_token: None,
        }],
        stacks: vec![Stack {
            id: StackId::MIN,
            parent: None,
            frame: FrameId::MIN,
        }],
    }
}

/// One sample.
fn sample(start: i64) -> SampleBlock {
    SampleBlock {
        generation: TargetGeneration::MIN,
        capture_id: ids().1,
        start: time(start),
        weight_unit: Unit::Count,
        offsets_ns: vec![RelativeNanos::new(0).expect("a valid duration")],
        threads: vec![ThreadId::new(1).expect("a valid ID")],
        stacks: vec![StackId::MIN],
        weights: vec![Count::new(1).expect("a count")],
    }
}

/// Records until the parent kills this process.
#[test]
#[ignore = "`a_killed_engine_keeps_each_saved_block` runs this test in a child process"]
fn child_that_records() {
    let Some(path) = env::var_os(DIRECTORY) else {
        return;
    };
    let store = open(path.as_ref());
    let mut recording = store.begin(start()).expect("a new capture");
    let scratch = recording.scratch_dir().expect("a directory");
    fs::write(scratch.join("trace.nettrace"), "raw").expect("a free name");
    let saved = recording.append_dictionary(0, dictionary());
    assert_eq!(saved.expect("a valid message"), Appended::Saved);
    for time in 1..=1000 {
        let saved = recording.append_samples(0, &sample(time));
        assert_eq!(saved.expect("a valid message"), Appended::Saved);
        println!("saved {time}");
    }
    // The input ends when the parent ends, so this process never stays behind.
    let _ = io::stdin().read_line(&mut String::new());
}

#[test]
fn a_killed_engine_keeps_each_saved_block() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let private = fs::Permissions::from_mode(0o700);
    fs::set_permissions(directory.path(), private).expect("the directory is ours");
    let mut child = Command::new(env::current_exe().expect("the path of the tests"))
        .args(["child_that_records", "--exact", "--ignored", "--nocapture"])
        .env(DIRECTORY, directory.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("a child process");
    let output = BufReader::new(child.stdout.take().expect("a pipe"));
    // The reader stays open until after the kill. Without it, the next report of the child fails.
    let mut lines = output.lines().map_while(Result::ok);
    let reports = lines.by_ref().filter(|line| line.contains("saved "));
    let reports = reports.take(REPORTS).count();
    child.kill().expect("the child still runs");
    let status = child.wait().expect("the end of the child");
    drop(lines);
    assert_eq!((reports, status.signal()), (REPORTS, Some(9)), "{status}");

    let store = open(directory.path());
    let [recovered] = &store.recovery().captures[..] else {
        panic!("{:?}", store.recovery());
    };
    let result = &recovered.result;
    assert!(matches!(result, Ok(CaptureState::Partial)), "{result:?}");
    assert!(recovered.quarantined.is_empty(), "{recovered:?}");
    assert!(store.recovery().left_alone.is_empty());
    for entry in ["staging/w/c", "captures/w/c/scratch"] {
        assert!(!directory.path().join(entry).exists(), "{entry}");
    }

    let (workspace, capture) = ids();
    let snapshot = store.capture(&workspace, &capture).expect("a capture");
    assert_eq!(snapshot.manifest().members[0].end, MemberEnd::Interrupted);
    let range = TimeRange::new(time(0), time(i64::MAX)).expect("a valid range");
    let blocks = snapshot.samples(0, range).expect("a member");
    let times: Vec<_> = blocks
        .map(|block| block.expect("a good block").start.get())
        .collect();
    assert!(times.len() >= REPORTS, "{times:?}");
    assert!(
        times.iter().copied().eq(1..=times.len() as i64),
        "{times:?}"
    );
    drop((snapshot, store));
    assert!(open(directory.path()).recovery().captures.is_empty());
}

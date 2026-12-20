//! Checks the start after a crash.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::path::{Path, PathBuf};

use overclock_protocol::worker::FaultCode;
use tempfile::TempDir;

use super::*;
use crate::evidence::catalog::tests::{FakeDisk, Place, StopAt, THREE_VERSIONS, set_mode};
use crate::evidence::recording::tests::{
    anchor, files_below, new_disk, record, start, state_on_disk, store_on,
};
use crate::evidence::{Access, EvidenceStore, StoreOptions};

const MANIFEST: &str = "manifest-000001.json";

/// Records captures whose engine stops before a step of the end. Their workspace comes first.
///
/// Each capture has the blocks 1 and 5 with counters, 2 with the dictionary, and 3 and 4 with
/// samples.
fn crashed(captures: &[(&str, &str, WriteStep)]) -> Place {
    let (place, disk) = (Place::new(), StopAt::nothing());
    let store = store_on(&place, disk.clone());
    for (space, id, step) in captures {
        disk.set(Some(*step));
        let result = record(&store, space, id, true);
        assert!(matches!(result, Err(EvidenceError::LowDisk)), "{result:?}");
    }
    place
}

/// Returns the files of a data directory without the catalog.
fn contents(place: &Place) -> BTreeMap<PathBuf, Vec<u8>> {
    let files = files_below(&place.root()).into_iter();
    let files = files.filter(|path| !path.starts_with(place.file("backups")));
    let files = files.filter(|path| {
        let name = path.file_name().expect("a file").to_string_lossy();
        !name.starts_with("catalog.db")
    });
    let content = |path: &PathBuf| match fs::read_link(path) {
        // The target of a link is not a part of the directory.
        Ok(target) => target.into_os_string().into_vec(),
        Err(_) => fs::read(path).expect("a file"),
    };
    files.map(|path| (path.clone(), content(&path))).collect()
}

/// Opens a store that has nothing to recover.
fn check_unchanged(place: &Place, case: &str) {
    let before = contents(place);
    let store = store_on(place, new_disk());
    assert!(store.recovery().captures.is_empty(), "{case}");
    assert!(contents(place) == before, "{case}: the files changed");
}

/// Starts two times after a crash and returns the state of the capture.
///
/// A capture that lost its end must have exactly the blocks that were on the disk.
pub(in crate::evidence) fn check_restart(
    place: &Place,
    space: &str,
    id: &str,
    case: &str,
) -> Option<CaptureState> {
    let blocks = |parent: &str| {
        let names = fs::read_dir(place.file(&format!("{parent}/{space}/{id}")));
        let names = names.into_iter().flatten();
        let names = names.map(|it| it.expect("an entry").file_name().into_string());
        let names = names.map(|it| it.expect("a UTF-8 name"));
        let mut names: Vec<_> = names.filter(|it| it.ends_with(".block")).collect();
        names.sort();
        names
    };
    let before = [blocks("staging"), blocks("captures")].concat();
    let store = store_on(place, new_disk());
    assert!(store.recovery().left_alone.is_empty(), "{case}");
    let is_good = |it: &RecoveredCapture| it.result.is_ok() && it.quarantined.is_empty();
    assert!(store.recovery().captures.iter().all(is_good), "{case}");
    drop(store);

    assert!(files_below(&place.file("staging")).is_empty(), "{case}");
    let scratch = place.file(&format!("captures/{space}/{id}/{SCRATCH}"));
    assert!(!scratch.exists(), "{case}");
    let found = state_on_disk(place, space, id);
    assert!(
        !matches!(found, Some((CaptureState::Recording, _))),
        "{case}"
    );
    if let Some((state, Some(manifest))) = &found
        && manifest.members[0].end == MemberEnd::Interrupted
    {
        assert_eq!(*state, CaptureState::Partial, "{case}");
        let member = &manifest.members[0];
        let saved: Vec<_> = member
            .blocks
            .iter()
            .map(|it| it.header.file_name())
            .collect();
        assert_eq!(saved, before, "{case}");
    }
    check_unchanged(place, case);
    found.map(|(state, _)| state)
}

#[test]
fn only_verified_blocks_survive() {
    /// Damages a capture. The second path is the capture with the same ID in another workspace.
    type Change = fn(&Path, &Path);
    fn block(directory: &Path, sequence: u64) -> PathBuf {
        directory.join(format!("0-{sequence:06}.block"))
    }
    fn cut(path: &Path) {
        let content = fs::read(path).expect("a file");
        fs::write(path, &content[..content.len() - 1]).expect("a file");
    }
    const FILES: [&str; 3] = ["0-000002.block", "0-000003.block", "0-000004.block"];
    let [_, third, fourth] = FILES;
    /// The name, the damage, the sequences that survive, and the names in the quarantine.
    type Case<'a> = (&'a str, Change, &'a [u64], &'a [&'a str]);
    let cases: [Case<'_>; 11] = [
        (
            "a cut block",
            |c, _| cut(&block(c, 4)),
            &[1, 2, 3, 5],
            &[fourth, MANIFEST],
        ),
        (
            "a changed block",
            |c, _| {
                let mut content = fs::read(block(c, 3)).expect("a file");
                content[100] ^= 1;
                fs::write(block(c, 3), content).expect("a file");
            },
            &[1, 2, 4, 5],
            &[third, MANIFEST],
        ),
        (
            "a missing block",
            |c, _| fs::remove_file(block(c, 3)).expect("a file"),
            &[1, 2, 4, 5],
            &[MANIFEST],
        ),
        (
            "swapped blocks",
            |c, _| {
                fs::rename(block(c, 3), c.join("x")).expect("a file");
                fs::rename(block(c, 4), block(c, 3)).expect("a file");
                fs::rename(c.join("x"), block(c, 4)).expect("a file");
            },
            &[1, 2, 5],
            &[third, fourth, MANIFEST],
        ),
        (
            "a block of another workspace",
            |c, other| {
                fs::copy(block(other, 3), block(c, 3)).expect("a copy");
            },
            &[1, 2, 4, 5],
            &[third, MANIFEST],
        ),
        (
            "a link to a block",
            |c, other| {
                fs::remove_file(block(c, 4)).expect("a file");
                symlink(block(other, 4), block(c, 4)).expect("a free name");
            },
            &[1, 2, 3, 5],
            &[fourth, MANIFEST],
        ),
        (
            "no dictionary",
            |c, _| fs::remove_file(block(c, 2)).expect("a file"),
            &[1, 5],
            &[third, fourth, MANIFEST],
        ),
        (
            "a cut manifest",
            |c, _| cut(&c.join(MANIFEST)),
            &[1, 2, 3, 4, 5],
            &[MANIFEST],
        ),
        (
            "a manifest above the size limit",
            |c, _| {
                let file = fs::File::options().write(true).open(c.join(MANIFEST));
                let size = MAX_MANIFEST_BYTES as u64 + 1;
                file.expect("a file").set_len(size).expect("a sparse file");
            },
            &[1, 2, 3, 4, 5],
            &[MANIFEST],
        ),
        (
            "a manifest of another workspace",
            |c, other| {
                fs::copy(other.join(MANIFEST), c.join(MANIFEST)).expect("a copy");
            },
            &[1, 2, 3, 4, 5],
            &[MANIFEST],
        ),
        (
            "no manifest",
            |c, _| fs::remove_file(c.join(MANIFEST)).expect("a file"),
            &[1, 2, 3, 4, 5],
            &[],
        ),
    ];
    for (parent, step) in [
        ("staging", WriteStep::MoveCapture),
        ("captures", WriteStep::CommitCapture),
    ] {
        for (name, change, survivors, quarantined) in cases {
            let case = &format!("{name} in {parent}");
            let place = crashed(&[("w", "c", step), ("other", "c", step)]);
            let directory = |space| place.file(&format!("{parent}/{space}/c"));
            change(&directory("w"), &directory("other"));

            let store = store_on(&place, new_disk());
            let [other, recovered] = &store.recovery().captures[..] else {
                panic!("{case}: {:?}", store.recovery());
            };
            assert!(matches!(other.result, Ok(CaptureState::Ready)), "{case}");
            assert!(other.quarantined.is_empty(), "{case}");
            assert_eq!(recovered.capture, start("w", "c", &[]).key());
            let result = &recovered.result;
            assert!(matches!(result, Ok(CaptureState::Partial)), "{case}");
            assert_eq!(recovered.quarantined, quarantined, "{case}");
            drop(store);

            let (state, manifest) = state_on_disk(&place, "w", "c").expect("a row");
            assert_eq!(state, CaptureState::Partial, "{case}");
            let member = &manifest.expect("a manifest").members[0];
            let found: Vec<_> = member.blocks.iter().map(|it| it.header.sequence).collect();
            assert_eq!(found, survivors, "{case}");
            assert_eq!(member.lost_blocks, 5 - found.len() as u64, "{case}");
            let facts = (&member.end, member.bound, member.dropped_messages);
            assert_eq!(facts, (&MemberEnd::Interrupted, anchor(0), None), "{case}");
            let context = member.context.as_ref().expect("a context");
            let missing = context.missing.iter();
            let missing: Vec<_> = missing
                .map(|it| (it.start().get(), it.end().get()))
                .collect();
            assert_eq!(missing[..2], [(0, 1), (6, 20)], "{case}");
            let (state, _) = state_on_disk(&place, "other", "c").expect("a row");
            assert_eq!(state, CaptureState::Ready, "{case}");
            check_unchanged(&place, case);
        }
    }
}

#[test]
fn a_recovery_can_use_the_reserve() {
    let place = crashed(&[("w", "c", WriteStep::WriteManifest)]);
    let broken = place.file("staging/w/c/0-000003.block");
    fs::write(broken, "damaged").expect("a file");
    let options = StoreOptions {
        // The recovery has space for its transaction, but each other write is refused.
        reserve_bytes: u64::MAX,
        disk: FakeDisk::failing(1 << 30, 0..0, ErrorKind::Other),
        ..StoreOptions::default()
    };
    let data = place.acquire().expect("no writer");
    let store = EvidenceStore::open(data, options).expect("a store");
    let refused = store.begin(start("w", "new", &["t"]));
    assert!(
        matches!(refused, Err(EvidenceError::LowDisk)),
        "{refused:?}"
    );
    let [recovered] = &store.recovery().captures[..] else {
        panic!("{:?}", store.recovery());
    };
    let result = &recovered.result;
    assert!(matches!(result, Ok(CaptureState::Partial)), "{result:?}");
    assert_eq!(recovered.quarantined, ["0-000003.block"]);
}

#[test]
fn a_recovery_can_stop_at_each_step() {
    let ids = ["blocks", "manifest", "moved", "damaged", "lost"];
    let prepare = || {
        let place = crashed(&[
            ("w", ids[0], WriteStep::WriteManifest),
            ("w", ids[1], WriteStep::MoveCapture),
            ("w", ids[2], WriteStep::CommitCapture),
            ("w", ids[3], WriteStep::CommitCapture),
            ("w", ids[4], WriteStep::WriteManifest),
        ]);
        let damaged = place.file("captures/w/damaged/0-000003.block");
        fs::write(damaged, "damaged").expect("a file");
        for file in files_below(&place.file("staging/w/lost")) {
            fs::write(file, "damaged").expect("a file");
        }
        plant(&place, "staging/w/orphan");
        place
    };
    let result = |place: &Place| {
        let captures = ids.map(|id| {
            let (state, mut manifest) = state_on_disk(place, "w", id).expect("a row");
            if let Some(manifest) = &mut manifest {
                // A later start has another time.
                manifest.finished = manifest.requested;
            }
            (state, manifest)
        });
        let files: Vec<_> = contents(place).into_keys().collect();
        let root = place.root();
        let files = files
            .iter()
            .map(|it| it.strip_prefix(&root).expect("a file"));
        (captures, files.map(Path::to_owned).collect::<Vec<_>>())
    };
    let place = prepare();
    drop(store_on(&place, new_disk()));
    let expected = result(&place);
    use CaptureState::{Failed, Partial, Ready};
    let states = expected.0.each_ref().map(|(state, _)| *state);
    assert_eq!(states, [Partial, Ready, Ready, Partial, Failed]);

    for forever in [false, true] {
        let mut call = 0;
        loop {
            let place = prepare();
            let end = if forever { usize::MAX } else { call + 1 };
            let disk = FakeDisk::failing(u64::MAX, call..end, ErrorKind::Other);
            drop(store_on(&place, disk.clone()));
            if disk.take_events().len() <= call {
                break;
            }
            let case = format!("call {call}, forever: {forever}");
            drop(store_on(&place, new_disk()));
            assert!(result(&place) == expected, "{case}: {:?}", result(&place));
            check_unchanged(&place, &case);
            call += 1;
        }
        assert!(call > 20, "{call} calls");
    }
}

/// Creates a private directory with a file.
fn plant(place: &Place, entry: &str) {
    let path = place.file(entry);
    let created = DirBuilder::new().recursive(true).mode(0o700).create(&path);
    created.expect("a free name");
    fs::write(path.join("0-000001.block"), "unknown").expect("a file");
}

#[test]
fn only_files_of_the_store_go_away() {
    let place = crashed(&[("w", "c", WriteStep::WriteManifest)]);
    let store = store_on(&place, new_disk());
    assert!(matches!(
        record(&store, "w", "ready", false),
        Ok(CaptureState::Ready)
    ));
    let failed = store
        .begin(start("w", "failed", &["t"]))
        .expect("a capture");
    let end = vec![MemberEnd::Faulted(FaultCode::TargetExited)];
    assert_eq!(failed.finish(end).expect("an end"), CaptureState::Failed);
    // This one still records, so its files are in `staging`.
    let records = store
        .begin(start("w", "records", &["t"]))
        .expect("a capture");
    drop((records, store));

    let outside = TempDir::new().expect("a temporary directory");
    fs::write(outside.path().join("trace"), "keep").expect("a file");
    let link = |entry: &str| symlink(outside.path(), place.file(entry)).expect("a free name");
    let unused = [
        "staging/w/orphan",
        "staging/w/orphan/scratch",
        "staging/w/ready",
        "staging/w/failed",
        "captures/w/failed",
    ];
    let unknown = [
        "staging/not valid",
        "staging/w/not valid",
        "captures/w/unknown",
    ];
    for entry in unused.iter().chain(&unknown) {
        plant(&place, entry);
    }
    for entry in [
        "staging/link",
        "staging/w/link",
        "captures/w/link",
        "staging/w/records/scratch",
    ] {
        link(entry);
    }
    let temporary = place.file("staging/w/records/0-000001.block.tmp");
    fs::write(&temporary, "part").expect("a free name");
    set_mode(&temporary, 0o600);

    for _ in 0..2 {
        let store = store_on(&place, new_disk());
        let left = [
            "staging/link",
            "staging/not valid",
            "staging/w/link",
            "staging/w/not valid",
            "captures/w/link",
            "captures/w/unknown",
        ];
        assert_eq!(store.recovery().left_alone, left);
        for entry in unused {
            assert!(!place.file(entry).exists(), "{entry}");
        }
        for entry in unknown {
            assert!(place.file(entry).join("0-000001.block").exists(), "{entry}");
        }
        let kept = fs::read(outside.path().join("trace")).expect("a file");
        assert_eq!(kept, b"keep");
    }
    for (id, expected) in [
        ("c", CaptureState::Partial),
        ("ready", CaptureState::Ready),
        ("records", CaptureState::Failed),
    ] {
        let (state, _) = state_on_disk(&place, "w", id).expect("a row");
        assert_eq!(state, expected, "{id}");
    }
    let quarantine = fs::read_dir(place.file("quarantine/w/records")).expect("a directory");
    let names: Vec<_> = quarantine
        .map(|it| it.expect("an entry").file_name())
        .collect();
    assert_eq!(names, [SCRATCH], "the link moves without its target");
}

#[test]
fn a_capture_that_cannot_recover_waits_for_the_next_start() {
    let step = WriteStep::MoveCapture;
    let place = crashed(&[("a", "c", step), ("b", "c", step)]);
    let (staging, elsewhere) = (place.file("staging/a/c"), place.file("elsewhere"));
    fs::rename(&staging, &elsewhere).expect("a free name");
    symlink(&elsewhere, &staging).expect("a free name");

    let store = store_on(&place, new_disk());
    let [bad, good] = &store.recovery().captures[..] else {
        panic!("{:?}", store.recovery());
    };
    let is_refused = matches!(bad.result, Err(EvidenceError::NotPrivate { .. }));
    assert!(is_refused, "{bad:?}");
    assert!(matches!(good.result, Ok(CaptureState::Ready)), "{good:?}");
    assert_eq!(store.recovery().left_alone, ["staging/a/c"]);
    drop(store);

    fs::remove_file(&staging).expect("a link");
    fs::rename(&elsewhere, &staging).expect("a free name");
    let state = check_restart(&place, "a", "c", "again");
    assert_eq!(state, Some(CaptureState::Ready));
}

#[test]
fn a_newer_catalog_gets_no_recovery() {
    let place = crashed(&[("w", "c", WriteStep::WriteManifest)]);
    plant(&place, "staging/w/orphan");
    drop(place.open(THREE_VERSIONS).expect("a newer catalog"));
    let content = || {
        let catalog = fs::read(place.file("catalog.db")).expect("a file");
        (contents(&place), catalog)
    };
    let before = content();

    let store = store_on(&place, new_disk());
    assert_eq!(store.access(), Access::ReadOnly);
    let report = store.recovery();
    assert!(report.captures.is_empty() && report.left_alone.is_empty());
    let key = start("w", "c", &[]).key();
    let result = store.capture(&key.workspace, &key.capture_id);
    let state = CaptureState::Recording;
    assert!(
        matches!(result, Err(EvidenceError::NotCommitted(found)) if found == state),
        "{result:?}"
    );
    drop(store);
    assert!(content() == before, "the files changed");
}

#[test]
fn captures_of_the_first_version_stay_usable() {
    let (place, disk) = (Place::new(), StopAt::nothing());
    let store = store_on(&place, disk.clone());
    record(&store, "w", "ready", false).expect("an end");
    disk.set(Some(WriteStep::WriteManifest));
    assert!(record(&store, "w", "c", false).is_err());
    drop(store);

    // The first version had no context in the catalog and in the manifest.
    let path = place.file(&format!("captures/w/ready/{MANIFEST}"));
    let mut old = manifest::decode(&fs::read(&path).expect("a file")).expect("a manifest");
    old.members[0].context = None;
    let content = manifest::encode(&old).expect("a JSON form");
    fs::write(&path, &content).expect("a file");
    let catalog = Connection::open(place.file("catalog.db")).expect("a database");
    let sql = "UPDATE capture SET manifest_sha256 = ?1 WHERE capture_id = 'ready'";
    let changed = catalog.execute(sql, [sha256(&content)]);
    assert_eq!(changed.expect("a valid query"), 1);
    let sql = "DROP TABLE metric; ALTER TABLE member DROP COLUMN context_start_ns;
        PRAGMA user_version = 1;";
    catalog.execute_batch(sql).expect("valid SQL");
    drop(catalog);

    let store = store_on(&place, new_disk());
    assert!(place.file("backups/catalog-v1.db").exists());
    let [recovered] = &store.recovery().captures[..] else {
        panic!("{:?}", store.recovery());
    };
    let result = &recovered.result;
    assert!(matches!(result, Ok(CaptureState::Partial)), "{result:?}");
    record(&store, "w", "new", true).expect("an end");
    for (id, blocks, has_context) in [("ready", 3, false), ("c", 3, false), ("new", 5, true)] {
        let (_, manifest) = state_on_disk(&place, "w", id).expect("a row");
        let member = &manifest.expect("a manifest").members[0];
        let facts = (member.blocks.len(), member.context.is_some());
        assert_eq!(facts, (blocks, has_context), "{id}");
    }
}

//! Checks the safe writes: their order, their failures and their free space.

use std::io::ErrorKind;
use std::sync::atomic::Ordering;

use super::*;
use crate::evidence::catalog::tests::{Event, FakeDisk, Place, RESERVE};

/// Opens a data directory with the directories `a` and `b`.
fn open(place: &Place, disk: &Arc<FakeDisk>) -> PrivateFiles {
    let files = place.files(disk.clone()).expect("a directory");
    files.ensure_directory("a").expect("a directory");
    files.ensure_directory("b").expect("a directory");
    disk.take_events();
    files
}

fn disk_with(available: u64) -> Arc<FakeDisk> {
    FakeDisk::failing(available, 0..0, ErrorKind::Other)
}

fn sync(place: &Place, entry: &str, names: &[&str]) -> Event {
    let names = names.iter().map(|&name| name.to_owned()).collect();
    Event::Sync(place.file(entry), names)
}

#[test]
fn a_file_and_then_its_name_go_to_the_disk() {
    let (place, disk) = (Place::new(), disk_with(u64::MAX));
    let files = open(&place, &disk);
    files
        .publish_file(WriteStep::WriteBlock, "a/file", b"text")
        .expect("a free name");
    let step = Event::Before(WriteStep::WriteBlock);
    let expected = [
        step.clone(),
        sync(&place, "a/file.tmp", &["content"]),
        step,
        sync(&place, "a", &["file"]),
    ];
    assert_eq!(disk.take_events(), expected);

    files.rename("a/file", "b/moved").expect("a free name");
    let expected = [sync(&place, "b", &["moved"]), sync(&place, "a", &[])];
    assert_eq!(disk.take_events(), expected, "both directories changed");
}

#[test]
fn a_failed_write_never_shows_a_part() {
    for call in 0..4 {
        let place = Place::new();
        open(&place, &disk_with(u64::MAX));
        // The open makes one check and no write now, because the directories exist.
        let disk = FakeDisk::failing(u64::MAX, call..call + 1, ErrorKind::Other);
        let files = place.files(disk).expect("a directory");
        let result = files.publish_file(WriteStep::WriteBlock, "a/file", b"text");
        assert!(
            matches!(result, Err(EvidenceError::Io { .. })),
            "{result:?}"
        );
        assert!(!place.file("a/file.tmp").exists(), "call {call}");
        let content = fs::read(place.file("a/file")).ok();
        // The last call is after the change of the name.
        assert_eq!(content.as_deref(), (call == 3).then_some(&b"text"[..]));
    }
}

/// A disk that does not keep the bytes of a file.
#[derive(Debug)]
struct BrokenDisk;

impl Disk for BrokenDisk {
    fn available(&self, _: &Path) -> io::Result<u64> {
        Ok(u64::MAX)
    }

    fn sync(&self, path: &Path) -> io::Result<()> {
        if path.is_file() {
            fs::write(path, "tex_")
        } else {
            Ok(())
        }
    }
}

#[test]
fn a_file_gets_its_name_only_with_the_correct_content() {
    let place = Place::new();
    let files = place.files(Arc::new(BrokenDisk)).expect("a directory");
    let result = files.publish_file(WriteStep::WriteBlock, "file", b"text");
    assert!(
        matches!(result, Err(EvidenceError::Io { .. })),
        "{result:?}"
    );
    assert!(!place.file("file").exists() && !place.file("file.tmp").exists());
}

#[test]
fn only_the_end_of_a_capture_uses_the_reserve() {
    let (place, disk) = (Place::new(), disk_with(u64::MAX));
    let files = open(&place, &disk);
    for (step, needed) in [
        (WriteStep::WriteBlock, RESERVE + 4),
        (WriteStep::WriteManifest, 4),
    ] {
        disk.available.store(needed - 1, Ordering::Relaxed);
        let low = files.publish_file(step, "a/file", b"text");
        assert!(
            matches!(low, Err(EvidenceError::LowDisk)),
            "{step:?}: {low:?}"
        );
        disk.available.store(needed, Ordering::Relaxed);
        files
            .publish_file(step, "a/file", b"text")
            .expect("exactly enough space");
    }
}

#[test]
fn a_read_stops_at_its_limit() {
    let (place, disk) = (Place::new(), disk_with(u64::MAX));
    let files = open(&place, &disk);
    files
        .publish_file(WriteStep::WriteBlock, "a/file", b"text")
        .expect("a free name");
    assert_eq!(files.read_file("a/file", 4).expect("a file"), b"text");
    let long = files.read_file("a/file", 3).map_err(|error| error.kind());
    assert_eq!(long, Err(ErrorKind::InvalidData));
    let missing = files.read_file("a/none", 3).map_err(|error| error.kind());
    assert_eq!(missing, Err(ErrorKind::NotFound));
}

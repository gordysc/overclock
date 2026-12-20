//! Checks the files, the migrations and the isolation of the catalog.

use std::ffi::OsStr;
use std::fs::{self, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;

use rusqlite::params;
use rustix::fs::Mode;
use rustix::process::{geteuid, umask};
use tempfile::TempDir;

use super::*;
use crate::evidence::{Disk, EvidenceStore, StoreOptions, SystemDisk};

/// The free space that the store of a test must leave.
const RESERVE: u64 = 1000;

/// The current schema and two more versions.
const THREE_VERSIONS: &[&str] = &[
    MIGRATIONS[0],
    "ALTER TABLE capture ADD COLUMN second TEXT;",
    "ALTER TABLE capture ADD COLUMN third TEXT;",
];

/// A disk with a fixed free space. It can fail one write.
#[derive(Debug)]
struct FakeDisk {
    /// The free space.
    available: u64,
    /// The number of the write that fails and its error.
    failure: Option<(usize, ErrorKind)>,
    /// The number of writes so far.
    writes: AtomicUsize,
}

impl FakeDisk {
    fn new(available: u64, failure: Option<(usize, ErrorKind)>) -> Arc<Self> {
        Arc::new(Self {
            available,
            failure,
            writes: AtomicUsize::new(0),
        })
    }
}

impl Disk for FakeDisk {
    fn available(&self, _: &Path) -> io::Result<u64> {
        Ok(self.available)
    }

    fn before(&self, _: WriteStep) -> io::Result<()> {
        let write = self.writes.fetch_add(1, Ordering::Relaxed);
        match self.failure {
            Some((failing, kind)) if failing == write => Err(kind.into()),
            _ => Ok(()),
        }
    }
}

/// A data directory that does not exist yet, with a path that is not UTF-8.
struct Place(TempDir);

impl Place {
    fn new() -> Self {
        Self(TempDir::new().expect("a temporary directory"))
    }

    fn root(&self) -> PathBuf {
        self.0
            .path()
            .join(OsStr::from_bytes(b"new/it's 100% \xff?"))
    }

    fn file(&self, entry: &str) -> PathBuf {
        self.root().join(entry)
    }

    fn open_on(&self, disk: Arc<dyn Disk>, migrations: &[&str]) -> Result<Catalog, EvidenceError> {
        Catalog::open_with(
            DataDirectory::open(&self.root(), disk, RESERVE)?,
            migrations,
        )
    }

    fn open(&self, migrations: &[&str]) -> Result<Catalog, EvidenceError> {
        self.open_on(FakeDisk::new(u64::MAX, None), migrations)
    }

    /// Creates the data directory with a catalog file that is not from the store.
    fn plant(&self, catalog: &[u8]) {
        drop(self.open(&[]).expect("an empty catalog"));
        fs::write(self.file(CATALOG), catalog).expect("the file is writable");
    }
}

/// Adds a capture that records.
fn insert(
    catalog: &Catalog,
    workspace: &str,
    capture: &str,
    time: i64,
) -> Result<(), EvidenceError> {
    catalog.write(|transaction| {
        transaction.execute(
            "INSERT INTO capture (workspace_id, capture_id, state, preset, duration_limit_ns,
                requested_utc_ns, engine_version, worker_major, worker_minor)
             VALUES (?1, ?2, 'recording', 'samples', ?3, ?4, '0.1.0', 1, 0)",
            params![workspace, capture, i64::MAX, time],
        )?;
        Ok(())
    })
}

/// Returns the capture IDs and times of a workspace.
fn captures(connection: &Connection, workspace: &str) -> Vec<(String, i64)> {
    let sql = "SELECT capture_id, requested_utc_ns FROM capture WHERE workspace_id = ?1
        ORDER BY capture_id";
    let mut statement = connection.prepare(sql).expect("the table exists");
    let rows = statement.query_map([workspace], |row| Ok((row.get(0)?, row.get(1)?)));
    rows.expect("a valid query")
        .collect::<Result<_, _>>()
        .expect("valid rows")
}

fn version_of(path: &Path) -> i64 {
    let connection = open_reader(path).expect("the database opens");
    read_version(&connection).expect("an Overclock catalog")
}

fn mode(path: &Path) -> u32 {
    let metadata = fs::symlink_metadata(path).expect("the entry exists");
    metadata.permissions().mode() & 0o7777
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, Permissions::from_mode(mode)).expect("the entry is ours");
}

#[test]
fn each_file_is_private_also_without_a_umask() {
    // The mask belongs to the process. The other tests do not depend on it.
    umask(Mode::empty());
    let place = Place::new();
    drop(place.open(MIGRATIONS).expect("a new catalog"));
    let catalog = place.open(THREE_VERSIONS).expect("a migrated catalog");
    insert(&catalog, "w", "c", 0).expect("a valid row");

    for directory in [ROOT_AND_PARENT, &DIRECTORIES].concat() {
        assert_eq!(mode(&place.file(directory)), 0o700, "{directory}");
    }
    for file in [
        CATALOG,
        SIDE_FILES[0],
        SIDE_FILES[1],
        "backups/catalog-v1.db",
    ] {
        assert_eq!(mode(&place.file(file)), 0o600, "{file}");
    }
}

/// The data directory and the parent that the store creates.
const ROOT_AND_PARENT: &[&str] = &[".", ".."];

#[test]
fn a_place_that_is_not_private_is_refused() {
    /// Changes a closed store. The second path is outside of the store.
    type Change = fn(&Place, &Path);
    let cases: [(&str, Change); 7] = [
        (".", |place, outside| {
            fs::rename(place.root(), outside).expect("a free name");
            symlink(outside, place.root()).expect("a free name");
        }),
        (".", |place, _| set_mode(&place.root(), 0o710)),
        (CATALOG, |place, _| set_mode(&place.file(CATALOG), 0o604)),
        (CATALOG, |place, outside| {
            fs::rename(place.file(CATALOG), outside).expect("a free name");
            symlink(outside, place.file(CATALOG)).expect("a free name");
        }),
        (CATALOG, |place, _| {
            fs::remove_file(place.file(CATALOG)).expect("the file exists");
            fs::create_dir(place.file(CATALOG)).expect("a free name");
        }),
        (SIDE_FILES[0], |place, outside| {
            symlink(outside, place.file(SIDE_FILES[0])).expect("a free name");
        }),
        ("captures", |place, _| {
            set_mode(&place.file("captures"), 0o770)
        }),
    ];
    for (index, (expected, change)) in cases.into_iter().enumerate() {
        let place = Place::new();
        drop(place.open(MIGRATIONS).expect("a new catalog"));
        change(&place, &place.0.path().join("outside"));

        // A slash at the end must not make the store follow a link.
        let root = place.root().join("");
        let result = EvidenceStore::open(&root, StoreOptions::default());
        match result {
            Err(EvidenceError::NotPrivate { path, .. }) => {
                assert_eq!(path, Path::new(expected), "case {index}");
            }
            other => panic!("case {index}: {other:?}"),
        }
    }
}

#[test]
fn a_directory_of_another_user_is_refused() {
    if geteuid().is_root() {
        return;
    }
    let result = DataDirectory::open(Path::new("/"), Arc::new(SystemDisk), 0);
    let Err(EvidenceError::NotPrivate { reason, .. }) = result else {
        panic!("{result:?}");
    };
    assert_eq!(reason, "another user owns it");
}

#[test]
fn a_write_leaves_the_reserve() {
    let place = Place::new();
    let low = place.open_on(FakeDisk::new(RESERVE - 1, None), &[]);
    assert!(matches!(low, Err(EvidenceError::LowDisk)), "{low:?}");
    assert!(!place.root().exists(), "nothing exists after a refusal");
    drop(
        place
            .open_on(FakeDisk::new(RESERVE, None), &[])
            .expect("exactly the reserve"),
    );

    // A migration can write each page two times. An empty database already has one page.
    let needed = |place: &Place| {
        let database = open_reader(&place.file(CATALOG)).expect("a database");
        RESERVE + TRANSACTION_BYTES + 2 * database_bytes(&database).expect("a size")
    };
    let first = needed(&place);
    let low = place.open_on(FakeDisk::new(first - 1, None), MIGRATIONS);
    assert!(matches!(low, Err(EvidenceError::LowDisk)), "{low:?}");
    let new = place.open_on(FakeDisk::new(first, None), MIGRATIONS);
    // The first migration really fits in the space that it asks for.
    let new = new.expect("exactly the necessary space");
    let files = [CATALOG, SIDE_FILES[0], SIDE_FILES[1]];
    let sizes = files.map(|file| fs::metadata(place.file(file)).expect("a file").len());
    assert!(sizes.iter().sum::<u64>() <= TRANSACTION_BYTES, "{sizes:?}");
    drop(new);

    let needed = needed(&place);
    let low = place.open_on(FakeDisk::new(needed - 1, None), THREE_VERSIONS);
    assert!(matches!(low, Err(EvidenceError::LowDisk)), "{low:?}");
    assert_eq!(version_of(&place.file(CATALOG)), 1);

    // A full disk does not stop a person from reading.
    let full = place.open_on(FakeDisk::new(0, None), MIGRATIONS);
    let full = full.expect("a current catalog needs no write");
    let refused = insert(&full, "w", "c", 0);
    assert!(
        matches!(refused, Err(EvidenceError::LowDisk)),
        "{refused:?}"
    );
    assert_eq!(captures(&full.reader().expect("a reader"), "w"), []);
    drop(full);

    // SQLite can also find that the disk is full. Here it is not allowed to add a page.
    let catalog = place.open(MIGRATIONS).expect("a current catalog");
    let full = catalog.write(|transaction| {
        transaction.pragma_update(None, "max_page_count", 1)?;
        Ok(transaction.execute("CREATE TABLE big AS SELECT zeroblob(100000)", [])?)
    });
    assert!(matches!(full, Err(EvidenceError::LowDisk)), "{full:?}");
    drop(catalog);

    let enough = place.open_on(FakeDisk::new(needed, None), &THREE_VERSIONS[..2]);
    enough.expect("exactly the necessary space");
}

#[test]
fn the_system_disk_reports_its_free_space() {
    let place = Place::new();
    let free = SystemDisk.available(place.0.path()).expect("a disk");
    assert!(free > 0);
    let missing = SystemDisk.available(&place.root());
    assert!(missing.is_err());

    let options = StoreOptions {
        reserve_bytes: 0,
        ..StoreOptions::default()
    };
    let store = EvidenceStore::open(&place.root(), options).expect("a new store");
    assert_eq!(store.access(), Access::ReadWrite);
}

#[test]
fn an_unfinished_creation_continues() {
    // The process stopped after it created the file, or after it selected the write-ahead log.
    let empty = Place::new();
    empty.plant(b"");
    let without_tables = Place::new();
    drop(
        without_tables
            .open(&[])
            .expect("a database without a version"),
    );
    let size = |place: &Place| fs::metadata(place.file(CATALOG)).expect("a file").len();
    assert_eq!(size(&empty), 0);
    assert!(size(&without_tables) > 0);

    for place in [empty, without_tables] {
        let catalog = place.open(MIGRATIONS).expect("a new catalog");
        insert(&catalog, "w", "c", 0).expect("a valid row");
        assert_eq!(version_of(&place.file(CATALOG)), 1);
        let backups = fs::read_dir(place.file("backups")).expect("a directory");
        assert_eq!(backups.count(), 0, "an empty catalog needs no backup");
    }
}

#[test]
fn a_failure_at_each_step_leaves_a_catalog_that_opens_again() {
    for kind in [ErrorKind::StorageFull, ErrorKind::Other] {
        // Each start has fewer steps left: no directory, and a catalog with a row.
        for has_catalog in [false, true] {
            let mut failures = 0;
            loop {
                let place = Place::new();
                if has_catalog {
                    let catalog = place.open(MIGRATIONS).expect("a new catalog");
                    insert(&catalog, "w", "c", 7).expect("a valid row");
                }
                let disk = FakeDisk::new(u64::MAX, Some((failures, kind)));
                let result = place.open_on(disk, THREE_VERSIONS);
                let case = format!("{kind} at write {failures}, catalog: {has_catalog}");
                match result {
                    Ok(_) => break,
                    Err(EvidenceError::LowDisk) if kind == ErrorKind::StorageFull => {}
                    Err(EvidenceError::Io { .. }) if kind == ErrorKind::Other => {}
                    Err(error) => panic!("{case}: {error:?}"),
                }

                assert!(!place.file(UNFINISHED_BACKUP).exists(), "{case}");
                let catalog = place.open(THREE_VERSIONS).expect(&case);
                assert_eq!(version_of(&place.file(CATALOG)), 3, "{case}");
                if has_catalog {
                    let rows = captures(&catalog.reader().expect("a reader"), "w");
                    assert_eq!(rows, [("c".to_owned(), 7)], "{case}");
                    assert_eq!(version_of(&place.file("backups/catalog-v1.db")), 1);
                }
                failures += 1;
            }
            // New: 2 files, 4 directories, 3 migrations. Old: 2 for the backup, 3 migrations.
            assert_eq!(failures, if has_catalog { 5 } else { 9 });
        }
    }
}

#[test]
fn a_migration_first_saves_the_old_catalog() {
    let place = Place::new();
    let catalog = place.open(MIGRATIONS).expect("a new catalog");
    insert(&catalog, "w", "before", 1).expect("a valid row");
    // A stopped backup left this file.
    fs::write(place.file(UNFINISHED_BACKUP), "part").expect("a free name");

    // The first connection stays open, so the row is only in the write-ahead log.
    let migrated = place.open(THREE_VERSIONS).expect("a migrated catalog");
    insert(&migrated, "w", "after", 2).expect("a valid row");

    let backup = place.file("backups/catalog-v1.db");
    assert_eq!(version_of(&backup), 1);
    let saved = open_reader(&backup).expect("a backup");
    assert_eq!(captures(&saved, "w"), [("before".to_owned(), 1)]);
    assert!(saved.prepare("SELECT third FROM capture").is_err());
    assert_eq!(version_of(&place.file(CATALOG)), 3);
    let files = fs::read_dir(place.file("backups")).expect("a directory");
    assert_eq!(files.count(), 1);
}

#[test]
fn a_damaged_backup_is_refused() {
    let place = Place::new();
    let catalog = place.open(MIGRATIONS).expect("a new catalog");
    for row in 0..100 {
        insert(&catalog, "w", &format!("{row}"), row).expect("a valid row");
    }
    drop(catalog);
    let file = place.file(CATALOG);
    check_backup(&file, 1).expect("a complete catalog");
    let other = check_backup(&file, 2);
    assert!(
        matches!(other, Err(EvidenceError::InvalidBackup)),
        "{other:?}"
    );

    let mut content = fs::read(&file).expect("a file");
    // The first page stays, so the file still has the correct version.
    content[4096..].fill(0x55);
    fs::write(&file, content).expect("the file is writable");
    assert_eq!(version_of(&file), 1);
    assert!(check_backup(&file, 1).is_err());
}

#[test]
fn a_failed_migration_changes_nothing() {
    let place = Place::new();
    let catalog = place.open(MIGRATIONS).expect("a new catalog");
    insert(&catalog, "w", "c", 7).expect("a valid row");
    drop(catalog);

    let broken = [MIGRATIONS[0], "DELETE FROM capture; SELECT * FROM missing;"];
    let result = place.open(&broken);
    assert!(
        matches!(result, Err(EvidenceError::Database(_))),
        "{result:?}"
    );

    let catalog = place.open(MIGRATIONS).expect("the old version still opens");
    assert_eq!(catalog.access(), Access::ReadWrite);
    let rows = captures(&catalog.reader().expect("a reader"), "w");
    assert_eq!(rows, [("c".to_owned(), 7)]);
}

#[test]
fn a_newer_catalog_is_read_only_and_does_not_change() {
    let newer = Place::new();
    let writer = newer.open(&THREE_VERSIONS[..2]).expect("a new catalog");
    insert(&writer, "w", "c", 7).expect("a valid row");
    // While the writer is open, its version and its row are only in the write-ahead log. A copy of
    // the two files is the state that a stopped process leaves.
    let place = Place::new();
    drop(place.open(&[]).expect("an empty catalog"));
    let files = [CATALOG, SIDE_FILES[0]];
    for file in files {
        fs::copy(newer.file(file), place.file(file)).expect("a copy");
    }
    let content = || files.map(|file| fs::read(place.file(file)).expect("a file"));
    let before = content();
    assert!(before[1].len() > 1000, "the log has the content");

    let catalog = place.open(MIGRATIONS).expect("a newer catalog opens");
    assert_eq!(catalog.access(), Access::ReadOnly);
    let rows = captures(&catalog.reader().expect("a reader"), "w");
    assert_eq!(rows, [("c".to_owned(), 7)]);
    let refused = insert(&catalog, "w", "new", 8);
    assert!(
        matches!(refused, Err(EvidenceError::ReadOnly)),
        "{refused:?}"
    );
    let reader = catalog.reader().expect("a reader");
    assert!(reader.execute("DELETE FROM capture", []).is_err());
    drop((reader, catalog));
    assert!(content() == before, "the files changed");
}

#[test]
fn a_foreign_database_does_not_change() {
    let database = |sql: &str| {
        let directory = TempDir::new().expect("a temporary directory");
        let path = directory.path().join("foreign.db");
        let connection = Connection::open(&path).expect("a database");
        connection.execute_batch(sql).expect("valid SQL");
        drop(connection);
        fs::read(path).expect("a file")
    };
    let cases = [
        database("CREATE TABLE note (text TEXT);"),
        database("PRAGMA user_version = 1;"),
        database("PRAGMA application_id = 5; PRAGMA user_version = 1;"),
        database("PRAGMA application_id = 1329810507; CREATE TABLE note (text TEXT);"),
        database("PRAGMA application_id = 1329810507; PRAGMA user_version = -1;"),
        b"This is a text file and not a database.".repeat(100),
    ];
    for (index, content) in cases.into_iter().enumerate() {
        let place = Place::new();
        place.plant(&content);
        let result = place.open(MIGRATIONS);
        let refused = matches!(result, Err(EvidenceError::NotACatalog));
        assert!(refused, "case {index}: {result:?}");
        let after = fs::read(place.file(CATALOG)).expect("a file");
        assert!(after == content, "case {index}: the file changed");
    }
}

#[test]
fn a_reader_sees_only_complete_transactions() {
    let place = Place::new();
    let catalog = place.open(MIGRATIONS).expect("a new catalog");
    let count = |connection: &Connection| captures(connection, "w").len();
    let copy = "INSERT INTO capture SELECT workspace_id, 'copy', state, preset, duration_limit_ns,
        requested_utc_ns, finished_utc_ns, engine_version, worker_major, worker_minor, revision,
        manifest_sha256 FROM capture";
    insert(&catalog, "w", "first", 0).expect("a valid row");

    let failed: Result<(), _> = catalog.write(|transaction| {
        transaction.execute(copy, [])?;
        Err(EvidenceError::LowDisk)
    });
    assert!(failed.is_err());
    assert_eq!(
        count(&catalog.reader().expect("a reader")),
        1,
        "an error undoes the transaction"
    );

    let during = catalog.write(|transaction| {
        transaction.execute(copy, [])?;
        Ok(count(&catalog.reader()?))
    });
    assert_eq!(during.expect("a reader does not wait"), 1);
    assert_eq!(count(&catalog.reader().expect("a reader")), 2);
}

#[test]
fn the_writer_is_durable_and_checks_references() {
    let place = Place::new();
    let catalog = place.open(MIGRATIONS).expect("a new catalog");
    let settings = catalog.write(|transaction| {
        let sql = "SELECT journal_mode, synchronous, foreign_keys, trusted_schema
            FROM pragma_journal_mode, pragma_synchronous, pragma_foreign_keys,
                pragma_trusted_schema";
        Ok(transaction.query_row(sql, [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?)
    });
    let expected: (String, i64, i64, i64) = ("wal".to_owned(), 2, 1, 0);
    assert_eq!(settings.expect("the settings"), expected);

    let orphan = catalog.write(|transaction| {
        let sql =
            "INSERT INTO member VALUES ('w', 'none', 0, 't', 1, '11.0.0', 0, 0, 0, NULL, NULL)";
        Ok(transaction.execute(sql, [])?)
    });
    assert!(
        matches!(orphan, Err(EvidenceError::Database(_))),
        "{orphan:?}"
    );
    let without_manifest = insert(&catalog, "w", "c", 0).and_then(|()| {
        catalog.write(|it| Ok(it.execute("UPDATE capture SET state = 'ready'", [])?))
    });
    assert!(without_manifest.is_err(), "{without_manifest:?}");
}

#[test]
fn workspaces_and_similar_ids_never_mix() {
    let place = Place::new();
    let catalog = place.open(MIGRATIONS).expect("a new catalog");
    let long = "x".repeat(64);
    let rows = [
        ("w", "c", i64::MIN),
        ("w", "C", -1),
        ("W", "c", i64::MAX),
        ("other", "c", 0),
        (&long, &long, 1),
    ];
    for (workspace, capture, time) in rows {
        insert(&catalog, workspace, capture, time).expect("a new key");
        let again = insert(&catalog, workspace, capture, time);
        assert!(again.is_err(), "{workspace}/{capture} exists already");
    }

    let reader = catalog.reader().expect("a reader");
    let found = |workspace| captures(&reader, workspace);
    let row = |id: &str, time| (id.to_owned(), time);
    assert_eq!(found("w"), [row("C", -1), row("c", i64::MIN)]);
    assert_eq!(found("W"), [row("c", i64::MAX)]);
    assert_eq!(found("other"), [row("c", 0)]);
    assert_eq!(found(&long), [row(&long, 1)]);
    assert_eq!(found("unknown"), []);
}

/// More than one open in a process is not supported, but it must not damage the catalog.
#[test]
fn parallel_opens_do_not_damage_the_catalog() {
    const THREADS: usize = 8;
    for start in [&[], MIGRATIONS] {
        let place = Place::new();
        if !start.is_empty() {
            drop(place.open(start).expect("a new catalog"));
        }
        let barrier = Barrier::new(THREADS);
        thread::scope(|scope| {
            for thread in 0..THREADS {
                let (place, barrier) = (&place, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    let catalog = place.open(THREE_VERSIONS).expect("an open");
                    for row in 0..5 {
                        insert(&catalog, "w", &format!("{thread}-{row}"), row).expect("a row");
                    }
                });
            }
        });

        let reader = open_reader(&place.file(CATALOG)).expect("a reader");
        assert_eq!(captures(&reader, "w").len(), THREADS * 5);
        let check = reader.query_row("PRAGMA integrity_check", [], |row| row.get(0));
        assert_eq!(check, Ok("ok".to_owned()));
    }
}

#[test]
fn an_error_never_shows_an_absolute_path() {
    if geteuid().is_root() {
        return;
    }
    let place = Place::new();
    drop(place.open(MIGRATIONS).expect("a new catalog"));
    let private = place.0.path().to_str().expect("a UTF-8 path");
    let check = |error: EvidenceError| {
        let text = format!("{error} {error:?}");
        assert!(!text.contains(private), "{text}");
    };

    // SQLite puts the path in its message when it cannot open the file.
    set_mode(&place.file(CATALOG), 0);
    check(
        place
            .open(MIGRATIONS)
            .expect_err("the file is not readable"),
    );
    set_mode(&place.root(), 0o500);
    fs::write(place.0.path().join("file"), "").expect("a free name");
    check(
        DataDirectory::open(&place.root().join("sub"), Arc::new(SystemDisk), 0)
            .expect_err("the directory is not writable"),
    );
    set_mode(&place.root(), 0o700);
}

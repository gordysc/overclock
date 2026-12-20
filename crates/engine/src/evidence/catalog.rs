//! The SQLite database that lists the captures and their blocks.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, ToSql, Transaction, TransactionBehavior};

use super::error::EvidenceError;
use super::files::{PrivateFiles, WriteStep};
use super::store::Access;

#[cfg(test)]
pub(super) mod tests;

/// Marks a SQLite file as an Overclock catalog. The bytes are the text `OCLK`.
const APPLICATION_ID: i64 = 0x4F43_4C4B;

/// The database file.
const CATALOG: &str = "catalog.db";

/// The files that SQLite keeps beside the database. They get the permissions of the database.
const SIDE_FILES: [&str; 2] = ["catalog.db-wal", "catalog.db-shm"];

/// The name of a backup until it is complete.
const UNFINISHED_BACKUP: &str = "backups/catalog.tmp";

/// The directories beside the catalog.
const DIRECTORIES: [&str; 4] = ["backups", "staging", "captures", "quarantine"];

/// The time that a connection waits for a lock of another one.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The space that a transaction can need for new pages, also in the write-ahead log.
pub(super) const TRANSACTION_BYTES: u64 = 1024 * 1024;

/// The steps from an empty database to the current schema. Step `n` gives version `n + 1`.
///
/// Never change a released step. Add a new one at the end.
pub(super) const MIGRATIONS: &[&str] = &[
    include_str!("catalog/001_captures.sql"),
    include_str!("catalog/002_context.sql"),
];

/// The open database.
///
/// Fields drop from top to bottom, and the order matters. The writer closes first, while the lock
/// of the directory still keeps another engine away.
#[derive(Debug)]
pub(super) struct Catalog {
    /// The only connection that writes. A catalog of a newer version has none.
    writer: Option<Mutex<Connection>>,
    /// The directory of the database, with its lock.
    files: PrivateFiles,
}

impl Catalog {
    /// Opens the catalog. Creates or migrates it if necessary.
    pub(super) fn open(files: PrivateFiles) -> Result<Self, EvidenceError> {
        Self::open_with(files, MIGRATIONS)
    }

    /// Opens the catalog with another list of migrations.
    fn open_with(files: PrivateFiles, migrations: &[&str]) -> Result<Self, EvidenceError> {
        if !files.has_file(CATALOG)? {
            files.before_write(WriteStep::CreateCatalog, 0)?;
            files.create_file(CATALOG)?;
        }
        for file in SIDE_FILES {
            files.has_file(file)?;
        }

        // Look at the version without a way to write, because the file can belong to another
        // program or to a newer version.
        let version = read_version(&open_reader(&files.path(CATALOG))?)?;
        let latest = migrations.len() as i64;
        if version > latest {
            return Ok(Self {
                writer: None,
                files,
            });
        }

        for directory in DIRECTORIES {
            files.ensure_directory(directory)?;
        }
        let mut connection = open_writer(&files.path(CATALOG))?;
        if version < latest {
            // An empty database has nothing to save.
            if version > 0 {
                back_up(&files, &connection, version)?;
            }
            migrate(&files, &mut connection, migrations)?;
        }
        Ok(Self {
            writer: Some(Mutex::new(connection)),
            files,
        })
    }

    /// Returns the directory of the catalog and the captures.
    pub(super) fn files(&self) -> &PrivateFiles {
        &self.files
    }

    /// Returns whether the catalog accepts writes.
    pub(super) fn access(&self) -> Access {
        if self.writer.is_some() {
            Access::ReadWrite
        } else {
            Access::ReadOnly
        }
    }

    /// Runs `work` in one transaction. An error undoes all of it.
    pub(super) fn write<T>(
        &self,
        step: WriteStep,
        work: impl FnOnce(&Transaction<'_>) -> Result<T, EvidenceError>,
    ) -> Result<T, EvidenceError> {
        self.write_large((step, 0), work)
    }

    /// Runs `work` in one transaction that needs the given bytes above [`TRANSACTION_BYTES`].
    pub(super) fn write_large<T>(
        &self,
        need: (WriteStep, u64),
        work: impl FnOnce(&Transaction<'_>) -> Result<T, EvidenceError>,
    ) -> Result<T, EvidenceError> {
        let writer = self.writer.as_ref().ok_or(EvidenceError::ReadOnly)?;
        let mut connection = writer.lock().expect("catalog writer lock poisoned");
        transact(&self.files, &mut connection, need, work)
    }

    /// Opens a connection that can only read. It never waits for the writer.
    pub(super) fn reader(&self) -> Result<Connection, EvidenceError> {
        open_reader(&self.files.path(CATALOG))
    }
}

/// Opens a read-only connection to a database that exists.
///
/// The connection also reads changes that are only in the write-ahead log.
fn open_reader(path: &Path) -> Result<Connection, EvidenceError> {
    open_connection(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
}

/// Opens a connection with the settings that every connection needs. It never creates the file.
fn open_connection(path: &Path, access: OpenFlags) -> Result<Connection, EvidenceError> {
    let flags = access | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    // The schema of a file must not call functions with side effects.
    connection.pragma_update(None, "trusted_schema", false)?;
    Ok(connection)
}

/// Opens the connection that writes.
fn open_writer(path: &Path) -> Result<Connection, EvidenceError> {
    let connection = open_connection(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // A write-ahead log lets readers continue during a write. SQLite answers with the mode that it
    // really uses.
    let mode: String =
        connection.pragma_update_and_check(None, "journal_mode", "wal", |row| row.get(0))?;
    if mode != "wal" {
        return Err(EvidenceError::Database(rusqlite::ffi::SQLITE_CANTOPEN));
    }
    // A finished commit survives a power loss.
    connection.pragma_update(None, "synchronous", "full")?;
    connection.pragma_update(None, "foreign_keys", true)?;
    Ok(connection)
}

/// Returns the schema version of a catalog. An empty database has version 0.
fn read_version(connection: &Connection) -> Result<i64, EvidenceError> {
    // One statement sees one state of the file.
    let header: (i64, i64, i64) = connection.query_row(
        "SELECT application_id, user_version, (SELECT count(*) FROM sqlite_schema)
         FROM pragma_application_id, pragma_user_version",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    match header {
        (0, 0, 0) => Ok(0),
        (APPLICATION_ID, version @ 1.., _) => Ok(version),
        _ => Err(EvidenceError::NotACatalog),
    }
}

/// Runs `work` in one transaction after the check of the free space.
///
/// `bytes` is the space that `work` needs above [`TRANSACTION_BYTES`].
fn transact<T>(
    files: &PrivateFiles,
    connection: &mut Connection,
    (step, bytes): (WriteStep, u64),
    work: impl FnOnce(&Transaction<'_>) -> Result<T, EvidenceError>,
) -> Result<T, EvidenceError> {
    files.before_write(step, bytes + TRANSACTION_BYTES)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let result = work(&transaction)?;
    transaction.commit()?;
    Ok(result)
}

/// Runs the missing migrations, each in its own transaction together with its version.
fn migrate(
    files: &PrivateFiles,
    connection: &mut Connection,
    migrations: &[&str],
) -> Result<(), EvidenceError> {
    // A migration can write each page again, first to the write-ahead log and then to the database.
    let bytes = 2 * database_bytes(connection)?;
    for (version, sql) in (0..).zip(migrations) {
        transact(
            files,
            connection,
            (WriteStep::Transaction, bytes),
            |transaction| {
                // The version comes from the transaction, so a step never runs two times.
                if read_version(transaction)? == version {
                    transaction.execute_batch(sql)?;
                    transaction.pragma_update(None, "application_id", APPLICATION_ID)?;
                    transaction.pragma_update(None, "user_version", version + 1)?;
                }
                Ok(())
            },
        )?;
    }
    Ok(())
}

/// Copies the catalog to `backups/catalog-v<version>.db` and checks the copy.
fn back_up(
    files: &PrivateFiles,
    connection: &Connection,
    version: i64,
) -> Result<(), EvidenceError> {
    // A process that stopped during a backup leaves this file.
    files.remove_file(UNFINISHED_BACKUP)?;
    let result = write_backup(files, connection, version);
    if result.is_err() {
        // The first error is the useful one. The next backup removes the file again.
        let _ = files.remove_file(UNFINISHED_BACKUP);
    }
    result
}

/// Writes the temporary file of a backup, checks it and gives it its final name.
fn write_backup(
    files: &PrivateFiles,
    connection: &Connection,
    version: i64,
) -> Result<(), EvidenceError> {
    files.before_write(WriteStep::WriteBackup, database_bytes(connection)?)?;
    // SQLite accepts an empty file as the target and keeps its permissions.
    files.create_file(UNFINISHED_BACKUP)?;
    let path = files.path(UNFINISHED_BACKUP);
    // A path can have bytes that are not UTF-8. SQLite passes them on without a change.
    let target = ValueRef::Text(path.as_os_str().as_bytes());
    connection.execute("VACUUM INTO ?1", [&target as &dyn ToSql])?;
    files.sync_file(UNFINISHED_BACKUP)?;

    check_backup(&path, version)?;

    files.before_write(WriteStep::PublishBackup, 0)?;
    files.rename(UNFINISHED_BACKUP, &format!("backups/catalog-v{version}.db"))
}

/// Reads a backup and makes sure that it is a complete catalog of `version`.
fn check_backup(path: &Path, version: i64) -> Result<(), EvidenceError> {
    let copy = open_reader(path)?;
    let check: String = copy.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check == "ok" && read_version(&copy)? == version {
        Ok(())
    } else {
        Err(EvidenceError::InvalidBackup)
    }
}

/// Returns the size of the database, with the part that is only in the write-ahead log.
fn database_bytes(connection: &Connection) -> Result<u64, EvidenceError> {
    let sql = "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size";
    let bytes: i64 = connection.query_row(sql, [], |row| row.get(0))?;
    Ok(bytes.unsigned_abs())
}

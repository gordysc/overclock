//! The failures of the evidence store.

use std::io;
use std::path::{Path, PathBuf};

use rusqlite::ffi;

use super::manifest::CaptureState;

/// The reason that the evidence store refused or failed an operation.
///
/// A path is always relative to the data directory. An absolute path can hold the name of the user,
/// and the text of an error can reach a log.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EvidenceError {
    /// Another user can read or replace a file or directory of the store.
    #[error("{} in the data directory is not private: {reason}", path.display())]
    NotPrivate {
        /// The file or directory. The data directory itself is `.`.
        path: PathBuf,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// The operating system refused a file operation.
    #[error("cannot use {} in the data directory", path.display())]
    Io {
        /// The file or directory. The data directory itself is `.`.
        path: PathBuf,
        /// The answer of the operating system.
        source: io::Error,
    },
    /// The write would leave less free space than the reserve, or the disk is full.
    #[error("the disk has too little free space")]
    LowDisk,
    /// The catalog file belongs to another program or is damaged. The store did not change it.
    #[error("catalog.db is not an Overclock catalog")]
    NotACatalog,
    /// A newer version of Overclock wrote the catalog, so this version must not change it.
    #[error("the catalog is read-only because a newer version of Overclock wrote it")]
    ReadOnly,
    /// The workspace already has a capture with this ID.
    #[error("the capture exists already")]
    AlreadyExists,
    /// The workspace has no such capture, or the capture has no such member.
    ///
    /// A capture of another workspace gives the same error.
    #[error("the capture does not exist")]
    NotFound,
    /// The capture has no saved evidence, because it still records or because it failed.
    #[error("the capture has no evidence in the state {}", .0.as_str())]
    NotCommitted(CaptureState),
    /// A message or a request breaks a rule, so the store did not save it.
    #[error("the evidence is not valid: {0}")]
    Invalid(&'static str),
    /// The manifest or a block of a capture is not usable.
    #[error("a file of the capture is not usable: {0}")]
    Damaged(Damage),
    /// The copy of the catalog is not equal to the catalog. The store did not migrate it.
    #[error("the backup of the catalog is not usable")]
    InvalidBackup,
    /// SQLite failed. The number is its extended result code.
    #[error("SQLite failed with code {0}: {text}", text = ffi::code_to_str(*.0))]
    Database(i32),
}

/// The reason that a saved file is not usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Damage {
    /// The file does not exist.
    #[error("the file is missing")]
    Missing,
    /// The content is not what the store saved.
    #[error("the content is not correct")]
    Corrupt,
    /// A newer version of Overclock wrote the file in a format that this version cannot read.
    #[error("the format is unknown")]
    UnsupportedFormat,
    /// The operating system could not read the file. The content can still be correct.
    #[error("the file is not readable: {0}")]
    Unreadable(io::ErrorKind),
}

impl From<io::Error> for Damage {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            io::ErrorKind::InvalidData => Self::Corrupt,
            kind => Self::Unreadable(kind),
        }
    }
}

impl EvidenceError {
    /// Describes a failed operation on `path`, which is relative to the data directory.
    pub(super) fn io(path: &Path, source: io::Error) -> Self {
        match source.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::LowDisk,
            _ => Self::Io {
                path: path.to_owned(),
                source,
            },
        }
    }
}

/// Keeps only the code, because the text of the SQLite error can hold an absolute path.
impl From<rusqlite::Error> for EvidenceError {
    fn from(error: rusqlite::Error) -> Self {
        let code = match &error {
            rusqlite::Error::SqliteFailure(error, _)
            | rusqlite::Error::SqlInputError { error, .. } => error.extended_code.get(),
            _ => ffi::SQLITE_ERROR,
        };
        // The low byte of an extended code is the general code.
        match code & 0xff {
            ffi::SQLITE_FULL => Self::LowDisk,
            ffi::SQLITE_NOTADB => Self::NotACatalog,
            _ => Self::Database(code),
        }
    }
}

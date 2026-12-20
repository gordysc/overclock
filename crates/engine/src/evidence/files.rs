//! Private files in the data directory, and the one place that checks each write.

use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{self, Path, PathBuf};
use std::sync::Arc;

use rustix::process::geteuid;

use super::error::EvidenceError;

/// The data directory, relative to itself.
const ROOT: &str = ".";

/// A step that changes the data directory. A test can make each one fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WriteStep {
    /// Create a directory.
    CreateDirectory,
    /// Create the empty catalog file.
    CreateCatalog,
    /// Copy the catalog to a temporary file.
    WriteBackup,
    /// Give the copy its final name.
    PublishBackup,
    /// Run a transaction on the catalog.
    Transaction,
}

/// The disk that holds the data directory. Tests replace it.
pub trait Disk: fmt::Debug + Send + Sync {
    /// Returns the bytes that this user can still write to the disk of `path`.
    ///
    /// # Errors
    ///
    /// Returns the error of the operating system.
    fn available(&self, path: &Path) -> io::Result<u64>;

    /// Runs before each write. An error stops the write.
    ///
    /// # Errors
    ///
    /// The default never fails.
    fn before(&self, step: WriteStep) -> io::Result<()> {
        let _ = step;
        Ok(())
    }
}

/// The disk of the operating system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemDisk;

impl Disk for SystemDisk {
    fn available(&self, path: &Path) -> io::Result<u64> {
        let space = rustix::fs::statvfs(path)?;
        Ok(space.f_bavail.saturating_mul(space.f_frsize))
    }
}

/// The two things that the data directory can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A directory.
    Directory,
    /// A regular file.
    File,
}

/// The directory that holds all evidence. Only the current user can open its content.
///
/// All methods take paths relative to the directory.
#[derive(Debug)]
pub(super) struct DataDirectory {
    /// The absolute path, without a slash at the end.
    root: PathBuf,
    /// The disk that holds the directory.
    disk: Arc<dyn Disk>,
    /// The free space in bytes that a write must leave.
    reserve_bytes: u64,
}

impl DataDirectory {
    /// Opens the directory, or creates it with its missing parents.
    pub(super) fn open(
        root: &Path,
        disk: Arc<dyn Disk>,
        reserve_bytes: u64,
    ) -> Result<Self, EvidenceError> {
        let root = path::absolute(root).map_err(|error| EvidenceError::io(ROOT.as_ref(), error))?;
        let directory = Self {
            // `components` removes a slash at the end, which would make `lstat` follow a link.
            root: root.components().collect(),
            disk,
            reserve_bytes,
        };
        directory.ensure_directory(ROOT)?;
        Ok(directory)
    }

    /// Returns the absolute path of an entry.
    pub(super) fn path(&self, entry: &str) -> PathBuf {
        if entry == ROOT {
            self.root.clone()
        } else {
            self.root.join(entry)
        }
    }

    /// Allows a write of `bytes`. Every write of the store calls this method first.
    ///
    /// The disk must still have the reserve after the write.
    pub(super) fn before_write(&self, step: WriteStep, bytes: u64) -> Result<(), EvidenceError> {
        // The data directory does not exist before the first write.
        let mut ancestors = self.root.ancestors();
        let existing = ancestors.find(|path| path.exists()).unwrap_or(&self.root);
        let available = self.disk.before(step);
        let available = available.and_then(|()| self.disk.available(existing));
        let available = available.map_err(|error| EvidenceError::io(ROOT.as_ref(), error))?;
        match available.checked_sub(bytes) {
            Some(left) if left >= self.reserve_bytes => Ok(()),
            _ => Err(EvidenceError::LowDisk),
        }
    }

    /// Makes sure that a private directory exists.
    pub(super) fn ensure_directory(&self, entry: &str) -> Result<(), EvidenceError> {
        if self.is_private(entry, Kind::Directory)? {
            return Ok(());
        }
        self.before_write(WriteStep::CreateDirectory, 0)?;
        let path = self.path(entry);
        // `ancestors` starts with the path itself, so the missing parents come last.
        let missing: Vec<&Path> = path.ancestors().take_while(|path| !path.exists()).collect();
        for directory in missing.into_iter().rev() {
            // `recursive` accepts a directory that another thread created in the meantime.
            let created = DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory);
            // Each new name must be on the disk, or a power loss can remove the whole store.
            created
                .and_then(|()| sync_parent(directory))
                .map_err(|error| EvidenceError::io(entry.as_ref(), error))?;
        }
        self.is_private(entry, Kind::Directory).map(drop)
    }

    /// Returns whether a private file exists. A file that is not private gives an error.
    pub(super) fn has_file(&self, entry: &str) -> Result<bool, EvidenceError> {
        self.is_private(entry, Kind::File)
    }

    /// Creates an empty private file that does not exist yet.
    pub(super) fn create_file(&self, entry: &str) -> Result<(), EvidenceError> {
        let path = self.path(entry);
        let mut options = OpenOptions::new();
        let created = options.write(true).create_new(true).mode(0o600).open(&path);
        created
            .and_then(|_| sync_parent(&path))
            .map_err(|error| EvidenceError::io(entry.as_ref(), error))
    }

    /// Waits until the content of a file is on the disk.
    pub(super) fn sync_file(&self, entry: &str) -> Result<(), EvidenceError> {
        let synced = File::open(self.path(entry)).and_then(|file| file.sync_all());
        synced.map_err(|error| EvidenceError::io(entry.as_ref(), error))
    }

    /// Gives a file another name in the same directory. It replaces a file that has the name.
    pub(super) fn rename(&self, from: &str, to: &str) -> Result<(), EvidenceError> {
        let to_path = self.path(to);
        let renamed = fs::rename(self.path(from), &to_path);
        renamed
            .and_then(|()| sync_parent(&to_path))
            .map_err(|error| EvidenceError::io(to.as_ref(), error))
    }

    /// Removes a file if it exists.
    pub(super) fn remove_file(&self, entry: &str) -> Result<(), EvidenceError> {
        match fs::remove_file(self.path(entry)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                Err(EvidenceError::io(entry.as_ref(), error))
            }
            _ => Ok(()),
        }
    }

    /// Returns false when the entry does not exist, and an error when it is not private.
    fn is_private(&self, entry: &str, kind: Kind) -> Result<bool, EvidenceError> {
        // This call does not follow a link, so a link has the wrong type.
        let metadata = match fs::symlink_metadata(self.path(entry)) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(EvidenceError::io(entry.as_ref(), error)),
        };
        let reason = if kind == Kind::Directory && !metadata.is_dir() {
            "it is not a directory"
        } else if kind == Kind::File && !metadata.is_file() {
            "it is not a regular file"
        } else if metadata.uid() != geteuid().as_raw() {
            "another user owns it"
        } else if metadata.mode() & 0o077 != 0 {
            "its permissions let other users open it"
        } else {
            return Ok(true);
        };
        Err(EvidenceError::NotPrivate {
            path: entry.into(),
            reason,
        })
    }
}

/// Waits until a new or changed name is on the disk. The directory of the name holds it.
fn sync_parent(path: &Path) -> io::Result<()> {
    path.parent()
        .map_or(Ok(()), |parent| File::open(parent)?.sync_all())
}

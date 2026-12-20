//! Private files in the data directory, and the one place that checks each write.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{self, Path, PathBuf};
use std::sync::Arc;

use overclock_protocol::endpoint::effective_uid;

use super::directory::DataDirectory;
use super::error::EvidenceError;

#[cfg(test)]
mod tests;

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
    /// Write a block, or give it its final name.
    WriteBlock,
    /// Write a manifest, or give it its final name.
    WriteManifest,
    /// Move the directory of a capture to the finished captures.
    MoveCapture,
    /// Add the result of a capture to the catalog.
    CommitCapture,
    /// Remove files that nobody needs.
    RemoveFiles,
    /// Move a file that is not usable to the quarantine.
    Quarantine,
}

impl WriteStep {
    /// Returns whether the step can use the reserve. The end of a capture can, because the evidence
    /// is lost without it.
    const fn can_use_reserve(self) -> bool {
        matches!(
            self,
            Self::WriteManifest
                | Self::MoveCapture
                | Self::CommitCapture
                | Self::RemoveFiles
                | Self::Quarantine
        )
    }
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

    /// Waits until a file, or the names in a directory, are on the disk.
    ///
    /// # Errors
    ///
    /// Returns the error of the operating system.
    fn sync(&self, path: &Path) -> io::Result<()> {
        File::open(path)?.sync_all()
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

/// The files in the data directory. Only the current user can open them.
///
/// All methods take paths relative to the directory.
#[derive(Debug)]
pub(super) struct PrivateFiles {
    /// The absolute path of the directory, without a slash at the end.
    root: PathBuf,
    /// The disk that holds the directory.
    disk: Arc<dyn Disk>,
    /// The free space in bytes that a write must leave.
    reserve_bytes: u64,
    /// Keeps other engines away while the files are in use.
    _data: DataDirectory,
}

impl PrivateFiles {
    /// Checks that the directory is private. The lock of `data` does not check that.
    pub(super) fn open(
        data: DataDirectory,
        disk: Arc<dyn Disk>,
        reserve_bytes: u64,
    ) -> Result<Self, EvidenceError> {
        let root = path::absolute(data.path());
        let root = root.map_err(|error| EvidenceError::io(ROOT.as_ref(), error))?;
        let files = Self {
            // `components` removes a slash at the end, which would make `lstat` follow a link.
            root: root.components().collect(),
            disk,
            reserve_bytes,
            _data: data,
        };
        files.is_private(ROOT, Kind::Directory)?;
        Ok(files)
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
    /// The disk must still have the reserve after the write, except at the end of a capture.
    pub(super) fn before_write(&self, step: WriteStep, bytes: u64) -> Result<(), EvidenceError> {
        let available = self.disk.before(step);
        let available = available.and_then(|()| self.disk.available(&self.root));
        let available = available.map_err(|error| EvidenceError::io(ROOT.as_ref(), error))?;
        let reserve = if step.can_use_reserve() {
            0
        } else {
            self.reserve_bytes
        };
        match available.checked_sub(bytes) {
            Some(left) if left >= reserve => Ok(()),
            _ => Err(EvidenceError::LowDisk),
        }
    }

    /// Makes sure that a private directory exists. Its parent must exist.
    pub(super) fn ensure_directory(&self, entry: &str) -> Result<(), EvidenceError> {
        self.ensure_directory_for(WriteStep::CreateDirectory, entry)
    }

    /// Makes sure that a private directory exists for a step that can use the reserve.
    pub(super) fn ensure_directory_for(
        &self,
        step: WriteStep,
        entry: &str,
    ) -> Result<(), EvidenceError> {
        if self.is_private(entry, Kind::Directory)? {
            return Ok(());
        }
        match self.create(step, entry) {
            // Another thread was faster.
            Err(EvidenceError::AlreadyExists) => Ok(()),
            result => result,
        }
    }

    /// Creates a private directory that does not exist yet.
    pub(super) fn create_directory(&self, entry: &str) -> Result<(), EvidenceError> {
        self.create(WriteStep::CreateDirectory, entry)
    }

    /// Creates a private directory as a part of `step`.
    fn create(&self, step: WriteStep, entry: &str) -> Result<(), EvidenceError> {
        self.before_write(step, 0)?;
        let path = self.path(entry);
        let created = DirBuilder::new().mode(0o700).create(&path);
        created.map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => EvidenceError::AlreadyExists,
            _ => EvidenceError::io(entry.as_ref(), error),
        })?;
        self.sync_parent(&path).map_err(|error| {
            // Without this, the next try finds a directory that nobody uses. The call removes an
            // empty directory only.
            let _ = fs::remove_dir(&path);
            EvidenceError::io(entry.as_ref(), error)
        })
    }

    /// Returns whether a private directory exists. A link or a directory that is not private gives
    /// an error.
    pub(super) fn has_directory(&self, entry: &str) -> Result<bool, EvidenceError> {
        self.is_private(entry, Kind::Directory)
    }

    /// Returns the names in a directory in alphabetical order.
    pub(super) fn list(&self, entry: &str) -> Result<Vec<OsString>, EvidenceError> {
        let names = fs::read_dir(self.path(entry))
            .and_then(|entries| entries.map(|it| Ok(it?.file_name())).collect());
        let mut names: Vec<_> = names.map_err(|error| EvidenceError::io(entry.as_ref(), error))?;
        names.sort();
        Ok(names)
    }

    /// Returns whether a private file exists. A file that is not private gives an error.
    pub(super) fn has_file(&self, entry: &str) -> Result<bool, EvidenceError> {
        self.is_private(entry, Kind::File)
    }

    /// Creates an empty private file that does not exist yet.
    pub(super) fn create_file(&self, entry: &str) -> Result<(), EvidenceError> {
        let path = self.path(entry);
        new_file(&path)
            .and_then(|_| self.sync_parent(&path))
            .map_err(|error| EvidenceError::io(entry.as_ref(), error))
    }

    /// Writes a private file so that its name never shows a part of the content.
    pub(super) fn publish_file(
        &self,
        step: WriteStep,
        entry: &str,
        content: &[u8],
    ) -> Result<(), EvidenceError> {
        let temporary = format!("{entry}.tmp");
        let result = self
            .before_write(step, content.len() as u64)
            .and_then(|()| {
                self.write_file(&self.path(&temporary), content)
                    .map_err(|error| EvidenceError::io(entry.as_ref(), error))
            })
            .and_then(|()| self.before_write(step, 0))
            .and_then(|()| self.rename(&temporary, entry));
        if result.is_err() {
            // The first error is the useful one. The next start removes the file again.
            let _ = self.remove_file(&temporary);
        }
        result
    }

    /// Writes a new file, waits for the disk and compares the result.
    fn write_file(&self, path: &Path, content: &[u8]) -> io::Result<()> {
        new_file(path)?.write_all(content)?;
        self.disk.sync(path)?;
        if fs::read(path)? == content {
            Ok(())
        } else {
            Err(io::ErrorKind::InvalidData.into())
        }
    }

    /// Reads a file. A file above `max_bytes` gives [`io::ErrorKind::InvalidData`].
    pub(super) fn read_file(&self, entry: &str, max_bytes: usize) -> io::Result<Vec<u8>> {
        let mut content = Vec::new();
        let file = File::open(self.path(entry))?;
        file.take(max_bytes as u64 + 1).read_to_end(&mut content)?;
        if content.len() > max_bytes {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(content)
    }

    /// Waits until the content of a file is on the disk.
    pub(super) fn sync_file(&self, entry: &str) -> Result<(), EvidenceError> {
        let synced = self.disk.sync(&self.path(entry));
        synced.map_err(|error| EvidenceError::io(entry.as_ref(), error))
    }

    /// Moves a file or a directory. It replaces a file or an empty directory that has the name.
    pub(super) fn rename(&self, from: &str, to: &str) -> Result<(), EvidenceError> {
        let (from, to_path) = (self.path(from), self.path(to));
        let mut renamed = fs::rename(&from, &to_path).and_then(|()| self.sync_parent(&to_path));
        if from.parent() != to_path.parent() {
            renamed = renamed.and_then(|()| self.sync_parent(&from));
        }
        renamed.map_err(|error| EvidenceError::io(to.as_ref(), error))
    }

    /// Removes a directory with its content if it exists.
    pub(super) fn remove_directory(&self, entry: &str) -> Result<(), EvidenceError> {
        self.before_write(WriteStep::RemoveFiles, 0)?;
        match fs::remove_dir_all(self.path(entry)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                Err(EvidenceError::io(entry.as_ref(), error))
            }
            _ => Ok(()),
        }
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
        } else if metadata.uid() != effective_uid() {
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

    /// Waits until a new or changed name is on the disk. The directory of the name holds it.
    fn sync_parent(&self, path: &Path) -> io::Result<()> {
        path.parent()
            .map_or(Ok(()), |parent| self.disk.sync(parent))
    }
}

/// Creates an empty private file that does not exist yet.
fn new_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600).open(path)
}

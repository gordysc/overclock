//! The directory that one engine writes evidence to.

use std::io;
use std::path::{Path, PathBuf};

use overclock_protocol::endpoint::LockFile;

/// The proof that this process is the only writer of a data directory.
///
/// Code that writes evidence takes this value, so it cannot compile without the proof. Two engines
/// with different runtime directories can still share a data directory. The lock of the endpoint
/// does not stop them, but this one does.
#[derive(Debug)]
pub struct DataDirectory {
    /// The directory.
    path: PathBuf,
    /// The lock. It ends when the value is dropped.
    _lock: LockFile,
}

impl DataDirectory {
    /// Takes the directory, or returns `None` when a different engine writes to it.
    ///
    /// # Errors
    ///
    /// Returns an error when the lock file cannot be opened or locked.
    pub fn acquire(path: &Path) -> io::Result<Option<Self>> {
        let lock = LockFile::try_acquire(&path.join("writer.lock"))?;
        Ok(lock.map(|lock| Self {
            path: path.to_owned(),
            _lock: lock,
        }))
    }

    /// Returns the directory.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_data_directory_has_one_writer() {
        let root = tempfile::tempdir().unwrap();
        let acquire = || DataDirectory::acquire(root.path()).unwrap();

        let writer = acquire().expect("the first writer");
        assert_eq!(writer.path(), root.path());
        assert!(acquire().is_none(), "a second writer must wait");

        drop(writer);
        assert!(acquire().is_some(), "the directory must be free again");

        let absent = root.path().join("absent");
        assert!(DataDirectory::acquire(&absent).is_err());
    }
}

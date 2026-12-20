//! The entry point of the evidence store.

use std::sync::Arc;

use super::catalog::Catalog;
use super::directory::DataDirectory;
use super::error::EvidenceError;
use super::files::{Disk, PrivateFiles, SystemDisk};

/// The settings of an [`EvidenceStore`].
#[derive(Debug, Clone)]
pub struct StoreOptions {
    /// The free space in bytes that each write must leave on the disk.
    pub reserve_bytes: u64,
    /// The disk that holds the data directory.
    pub disk: Arc<dyn Disk>,
}

impl Default for StoreOptions {
    /// A reserve of 1 GiB on the disk of the operating system.
    fn default() -> Self {
        Self {
            reserve_bytes: 1024 * 1024 * 1024,
            disk: Arc::new(SystemDisk),
        }
    }
}

/// What this version of Overclock can do with a catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The store can read and write.
    ReadWrite,
    /// A newer version wrote the catalog, so the store can only read.
    ReadOnly,
}

/// The saved evidence of all workspaces, in one private data directory.
#[derive(Debug)]
pub struct EvidenceStore {
    /// The database that lists the captures.
    catalog: Catalog,
}

impl EvidenceStore {
    /// Opens the store in the directory, or creates it there.
    ///
    /// An older catalog gets a backup in `backups` and then the current schema. The store never
    /// changes a catalog of a newer version or of another program.
    ///
    /// The store keeps `data`, so no other engine can write until the store closes.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory or the catalog is not private, when the disk has too
    /// little free space for a necessary write, or when a file or the database fails.
    pub fn open(data: DataDirectory, options: StoreOptions) -> Result<Self, EvidenceError> {
        let files = PrivateFiles::open(data, options.disk, options.reserve_bytes)?;
        let catalog = Catalog::open(files)?;
        Ok(Self { catalog })
    }

    /// Returns whether the store accepts writes.
    pub fn access(&self) -> Access {
        self.catalog.access()
    }
}

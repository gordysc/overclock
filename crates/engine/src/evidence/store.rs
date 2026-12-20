//! The entry point of the evidence store.

use std::sync::Arc;

use overclock_protocol::ids::{CaptureId, WorkspaceId};
use overclock_protocol::units::UtcNanos;

use super::catalog::Catalog;
use super::clock::{Clock, SystemClock};
use super::directory::DataDirectory;
use super::error::EvidenceError;
use super::files::{Disk, PrivateFiles, SystemDisk};
use super::live::{LiveLimits, LiveRing};
use super::recording::{CaptureStart, Recording};
use super::recovery::{self, RecoveryReport};
use super::snapshot::{self, CaptureSnapshot, CaptureSummary};

/// The settings of an [`EvidenceStore`].
#[derive(Debug, Clone)]
pub struct StoreOptions {
    /// The free space in bytes that each write must leave on the disk.
    pub reserve_bytes: u64,
    /// The disk that holds the data directory.
    pub disk: Arc<dyn Disk>,
    /// The source of the start and end times of captures.
    pub clock: Arc<dyn Clock>,
    /// The limits of the live ring.
    pub live_limits: LiveLimits,
}

impl Default for StoreOptions {
    /// A reserve of 1 GiB on the disk of the operating system.
    fn default() -> Self {
        Self {
            reserve_bytes: 1024 * 1024 * 1024,
            disk: Arc::new(SystemDisk),
            clock: Arc::new(SystemClock),
            live_limits: LiveLimits::default(),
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
    pub(super) catalog: Arc<Catalog>,
    /// The source of the start and end times of captures.
    pub(super) clock: Arc<dyn Clock>,
    /// The newest counters of all targets.
    pub(super) live: Arc<LiveRing>,
    /// What the open found after a crash.
    recovery: RecoveryReport,
}

impl EvidenceStore {
    /// Opens the store in the directory, or creates it there.
    ///
    /// An older catalog gets a backup in `backups` and then the current schema. The store never
    /// changes a catalog of a newer version or of another program.
    ///
    /// The open then recovers each capture that did not end, because the engine stopped. See
    /// [`recovery`](Self::recovery). A catalog of a newer version gets no recovery.
    ///
    /// The store and its recordings keep `data`, so no other engine can write until all of them
    /// close.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory or the catalog is not private, when the disk has too
    /// little free space for a necessary write, or when a file or the database fails.
    pub fn open(data: DataDirectory, options: StoreOptions) -> Result<Self, EvidenceError> {
        let files = PrivateFiles::open(data, options.disk, options.reserve_bytes)?;
        let catalog = Catalog::open(files)?;
        let recovery = match catalog.access() {
            Access::ReadWrite => recovery::run(&catalog, options.clock.as_ref())?,
            Access::ReadOnly => RecoveryReport::default(),
        };
        Ok(Self {
            catalog: Arc::new(catalog),
            live: Arc::new(LiveRing::new(
                options.live_limits,
                Arc::clone(&options.clock),
            )),
            clock: options.clock,
            recovery,
        })
    }

    /// Returns what the open recovered, and what it left alone.
    pub fn recovery(&self) -> &RecoveryReport {
        &self.recovery
    }

    /// Returns the live ring. A capture copies its counters from here.
    pub fn live(&self) -> &LiveRing {
        &self.live
    }

    /// Returns whether the store accepts writes.
    pub fn access(&self) -> Access {
        self.catalog.access()
    }

    /// Starts a capture and saves the last 60 seconds of live counters of its members.
    ///
    /// The end of the capture saves the counters since then. A counter that the store cannot save
    /// never stops the capture. The manifest shows the missing time.
    ///
    /// # Errors
    ///
    /// Returns [`EvidenceError::AlreadyExists`] when the workspace has a capture with this ID, and
    /// [`EvidenceError::LowDisk`] when the disk has too little free space.
    pub fn begin(&self, start: CaptureStart) -> Result<Recording, EvidenceError> {
        Recording::begin(self, start)
    }

    /// Lists at most `limit` captures of a workspace, the newest first.
    ///
    /// `after` is the request time and the ID of the last capture of the page before. An unknown
    /// workspace has no captures.
    ///
    /// # Errors
    ///
    /// Returns an error when the database fails.
    pub fn captures(
        &self,
        workspace: &WorkspaceId,
        after: Option<(UtcNanos, &CaptureId)>,
        limit: usize,
    ) -> Result<Vec<CaptureSummary>, EvidenceError> {
        snapshot::list(&self.catalog, workspace, after, limit)
    }

    /// Opens the committed evidence of a capture.
    ///
    /// # Errors
    ///
    /// Returns [`EvidenceError::NotFound`] when the workspace has no such capture,
    /// [`EvidenceError::NotCommitted`] when it has no evidence, and [`EvidenceError::Damaged`] when
    /// its manifest is not the committed one.
    pub fn capture(
        &self,
        workspace: &WorkspaceId,
        capture: &CaptureId,
    ) -> Result<CaptureSnapshot, EvidenceError> {
        CaptureSnapshot::open(&self.catalog, workspace, capture)
    }
}

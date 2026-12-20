//! The read side of a capture.

use std::sync::Arc;

use overclock_protocol::ids::{CaptureId, WorkspaceId};
use overclock_protocol::units::UtcNanos;
use overclock_protocol::worker::{Dictionary, SampleBlock};
use rusqlite::{OptionalExtension, ffi, params};
use serde::de::DeserializeOwned;

use super::block::{self, BlockEntry, BlockKind, CaptureKey, sha256};
use super::catalog::Catalog;
use super::context;
use super::error::{Damage, EvidenceError};
use super::live::LivePayload;
use super::manifest::{self, CaptureState, Manifest, ManifestMember};
use super::range::TimeRange;

#[cfg(test)]
mod tests;

/// The largest manifest. The limits of a recording keep each manifest below it.
pub(super) const MAX_MANIFEST_BYTES: usize = 64 * 1024 * 1024;

/// One capture in a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureSummary {
    /// The capture.
    pub capture_id: CaptureId,
    /// The progress or the result.
    pub state: CaptureState,
    /// The name of the settings.
    pub preset: String,
    /// The time of the request.
    pub requested: UtcNanos,
    /// The time when the capture ended. Absent while it records.
    pub finished: Option<UtcNanos>,
}

/// A block that the store cannot read. Its data is missing from the result.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("block {sequence} of member {member} is not usable: {reason}")]
pub struct DamagedBlock {
    /// The index of the member in the capture.
    pub member: usize,
    /// The position of the block in the member.
    pub sequence: u64,
    /// The time that the block covers. Absent for a dictionary.
    pub extent: Option<TimeRange>,
    /// What is wrong with the block.
    pub reason: Damage,
}

/// One committed revision of a capture.
#[derive(Debug)]
pub struct CaptureSnapshot {
    /// The catalog and the files.
    catalog: Arc<Catalog>,
    /// The name of the capture.
    key: CaptureKey,
    /// The manifest of the revision.
    manifest: Manifest,
}

/// Returns the error for a row that this version did not write.
pub(super) fn invalid_row() -> EvidenceError {
    EvidenceError::Database(ffi::SQLITE_CORRUPT)
}

/// Returns the captures of a workspace that are older than `after`, the newest first.
pub(super) fn list(
    catalog: &Catalog,
    workspace: &WorkspaceId,
    after: Option<(UtcNanos, &CaptureId)>,
    limit: usize,
) -> Result<Vec<CaptureSummary>, EvidenceError> {
    // `~` sorts after each character of an ID, so the default comes before the first capture.
    let (time, id) = after.map_or((i64::MAX, "~"), |(time, id)| (time.get(), id.as_str()));
    let reader = catalog.reader()?;
    let mut statement = reader.prepare(
        "SELECT capture_id, state, preset, requested_utc_ns, finished_utc_ns FROM capture
         WHERE workspace_id = ?1 AND (requested_utc_ns, capture_id) < (?2, ?3)
         ORDER BY requested_utc_ns DESC, capture_id DESC LIMIT ?4",
    )?;
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut rows = statement.query(params![workspace.as_str(), time, id, limit])?;
    let mut captures = Vec::new();
    while let Some(row) = rows.next()? {
        let time = |nanos| UtcNanos::new(nanos).map_err(|_| invalid_row());
        captures.push(CaptureSummary {
            capture_id: CaptureId::new(row.get::<_, String>(0)?).map_err(|_| invalid_row())?,
            state: CaptureState::from_name(&row.get::<_, String>(1)?).ok_or_else(invalid_row)?,
            preset: row.get(2)?,
            requested: time(row.get(3)?)?,
            finished: row.get::<_, Option<i64>>(4)?.map(time).transpose()?,
        });
    }
    Ok(captures)
}

impl CaptureSnapshot {
    /// Opens the committed revision. The checksum in the catalog selects the manifest.
    pub(super) fn open(
        catalog: &Arc<Catalog>,
        workspace: &WorkspaceId,
        capture: &CaptureId,
    ) -> Result<Self, EvidenceError> {
        let row: Option<(String, Option<i64>, Option<[u8; 32]>)> = catalog
            .reader()?
            .query_row(
                "SELECT state, revision, manifest_sha256 FROM capture
                 WHERE workspace_id = ?1 AND capture_id = ?2",
                [workspace.as_str(), capture.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let (state, revision, hash) = row.ok_or(EvidenceError::NotFound)?;
        let (Some(revision), Some(hash)) = (revision, hash) else {
            let state = CaptureState::from_name(&state).ok_or_else(invalid_row)?;
            return Err(EvidenceError::NotCommitted(state));
        };

        let key = CaptureKey {
            workspace: workspace.clone(),
            capture_id: capture.clone(),
        };
        let name = manifest::file_name(revision as u64);
        let path = format!("{}/{name}", key.directory("captures"));
        let content = catalog.files().read_file(&path, MAX_MANIFEST_BYTES);
        let manifest = content.map_err(Damage::from).and_then(|content| {
            if sha256(&content) != hash {
                return Err(Damage::Corrupt);
            }
            manifest::decode(&content)
        });
        Ok(Self {
            catalog: Arc::clone(catalog),
            key,
            manifest: manifest.map_err(EvidenceError::Damaged)?,
        })
    }

    /// Returns the manifest.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Reads the frames and stacks of a member, block by block in the order of the worker.
    ///
    /// A block that is not usable gives an error, and the other blocks still follow. Samples can
    /// then use IDs that no dictionary has.
    ///
    /// # Errors
    ///
    /// Returns [`EvidenceError::NotFound`] when the capture has no such member.
    pub fn dictionary(
        &self,
        member: usize,
    ) -> Result<impl Iterator<Item = Result<Dictionary, DamagedBlock>>, EvidenceError> {
        let blocks = self.member(member)?.blocks.iter();
        let blocks = blocks.filter(|entry| entry.header.kind == BlockKind::Dictionary);
        Ok(blocks.map(|entry| self.load(entry)))
    }

    /// Finds the samples of a member in a range, block by block in the order of the block starts.
    ///
    /// The iterator reads one block at a time, and only blocks that overlap the range. A block that
    /// is not usable gives an error with its time, and the other blocks still follow.
    ///
    /// # Errors
    ///
    /// Returns [`EvidenceError::NotFound`] when the capture has no such member, and an error when
    /// the database fails.
    pub fn samples(
        &self,
        member: usize,
        range: TimeRange,
    ) -> Result<impl Iterator<Item = Result<SampleBlock, DamagedBlock>>, EvidenceError> {
        let blocks = self.blocks_in(member, BlockKind::Samples, range)?;
        Ok(blocks.into_iter().filter_map(move |entry| {
            let mut block = match self.load(entry) {
                Ok(block) => block,
                Err(damaged) => return Some(Err(damaged)),
            };
            clip(&mut block, range);
            (!block.offsets_ns.is_empty()).then_some(Ok(block))
        }))
    }

    /// Finds the saved live counters of a member in a range, block by block.
    ///
    /// The result has the counters whose interval has a moment in the range, and each gap of a block
    /// that the store reads for them. [`ManifestMember::context`] shows the time without counters.
    ///
    /// # Errors
    ///
    /// Returns [`EvidenceError::NotFound`] when the capture has no such member, and an error when
    /// the database fails.
    pub fn counters(
        &self,
        member: usize,
        range: TimeRange,
    ) -> Result<impl Iterator<Item = Result<Vec<LivePayload>, DamagedBlock>>, EvidenceError> {
        let blocks = self.blocks_in(member, BlockKind::Context, range)?;
        Ok(blocks.into_iter().map(move |entry| {
            let mut items: Vec<LivePayload> = self.load(entry)?;
            items.retain(|item| match item {
                LivePayload::Counters(counters) => {
                    let interval = context::interval(counters);
                    range.overlaps(interval.start().get(), interval.end().get())
                }
                LivePayload::Gap(_) => true,
            });
            Ok(items)
        }))
    }

    /// Returns the blocks of one kind that overlap a range, in the order of their start.
    ///
    /// A block without a time has only gaps, which can be at any time.
    fn blocks_in(
        &self,
        member: usize,
        kind: BlockKind,
        range: TimeRange,
    ) -> Result<Vec<&BlockEntry>, EvidenceError> {
        let facts = self.member(member)?;
        let reader = self.catalog.reader()?;
        let mut statement = reader.prepare(
            "SELECT sequence FROM block
             WHERE workspace_id = ?1 AND capture_id = ?2 AND member_index = ?3
                AND kind = ?6 AND ?4 < ?5
                AND (start_ns IS NULL OR (start_ns < ?5 AND end_ns > ?4))
             ORDER BY start_ns, sequence",
        )?;
        let parameters = params![
            self.manifest.workspace.as_str(),
            self.manifest.capture_id.as_str(),
            member as i64,
            range.start().get(),
            range.end().get(),
            kind.as_str(),
        ];
        let sequences = statement.query_map(parameters, |row| row.get::<_, i64>(0))?;
        let mut blocks = Vec::new();
        for sequence in sequences {
            let sequence = sequence? as u64;
            let found = facts
                .blocks
                .binary_search_by_key(&sequence, |entry| entry.header.sequence);
            blocks.push(&facts.blocks[found.map_err(|_| invalid_row())?]);
        }
        Ok(blocks)
    }

    /// Returns the facts about a member.
    fn member(&self, index: usize) -> Result<&ManifestMember, EvidenceError> {
        self.manifest
            .members
            .get(index)
            .ok_or(EvidenceError::NotFound)
    }

    /// Reads one block. It must be exactly the block of the manifest.
    fn load<T: DeserializeOwned>(&self, entry: &BlockEntry) -> Result<T, DamagedBlock> {
        let message = block::load(self.catalog.files(), &self.key, entry);
        message.map_err(|reason| DamagedBlock {
            member: entry.header.member,
            sequence: entry.header.sequence,
            extent: entry.header.extent,
            reason,
        })
    }
}

/// Removes the samples outside of `range`. The offsets never decrease.
fn clip(block: &mut SampleBlock, range: TimeRange) {
    let start = block.start;
    let before = |limit| {
        let is_before = |offset: &_| start.checked_add(*offset).is_some_and(|time| time < limit);
        block.offsets_ns.partition_point(is_before)
    };
    let (first, end) = (before(range.start()), before(range.end()));
    /// Keeps the entries from `first` up to `end`.
    fn keep<T>(column: &mut Vec<T>, first: usize, end: usize) {
        column.truncate(end);
        column.drain(..first);
    }
    keep(&mut block.offsets_ns, first, end);
    keep(&mut block.threads, first, end);
    keep(&mut block.stacks, first, end);
    keep(&mut block.weights, first, end);
}

//! The write side of a capture: from its start to its commit.
//!
//! The blocks and the manifest go to `staging/<workspace>/<capture>`. The directory then moves to
//! `captures`, and one transaction makes it visible. Until that transaction the catalog says
//! `recording`, so the next start can find and recover each capture that did not end.
//!
//! IDs are names of directories. Two of them can differ only in case, so the file system must be
//! case-sensitive.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use overclock_protocol::ids::{CaptureId, WorkspaceId};
use overclock_protocol::message::InvalidMessageError;
use overclock_protocol::units::{MonotonicNanos, RelativeNanos, TargetGeneration, UtcNanos};
use overclock_protocol::version::ProtocolVersion;
use overclock_protocol::worker::{
    Bound, Dictionary, FrameId, Gap, SampleBlock, Session, Stack, StackId,
};
use rusqlite::{Transaction, ffi, params};
use serde::Serialize;

use super::block::{self, BlockEntry, BlockHeader, BlockKind, sha256};
use super::catalog::Catalog;
use super::clock::Clock;
use super::error::EvidenceError;
use super::files::WriteStep;
use super::manifest::{self, CaptureState, Manifest, ManifestMember, MemberEnd, state_of};
use super::range::TimeRange;
use super::store::Access;

#[cfg(test)]
pub(super) mod tests;

/// The most members of a capture.
const MAX_MEMBERS: usize = 16;

/// The most blocks of a member. It limits the size of the manifest.
const MAX_BLOCKS: u64 = 10_000;

/// The most frames and stacks of a member together. It limits the memory of a recording.
const MAX_DICTIONARY_ENTRIES: usize = 1_000_000;

/// The directory in a staging directory that holds the raw trace of the worker.
const SCRATCH: &str = "scratch";

/// The facts about a capture that are known before it records.
#[derive(Debug, Clone)]
pub struct CaptureStart {
    /// The workspace that can read the capture.
    pub workspace: WorkspaceId,
    /// The capture. It must be new in the workspace.
    pub capture_id: CaptureId,
    /// The name of the settings.
    pub preset: String,
    /// The longest time that the capture can record.
    pub duration_limit: RelativeNanos,
    /// The protocol version of the worker.
    pub worker_version: ProtocolVersion,
    /// The processes to record. The index in this list names the member in later calls.
    pub members: Vec<Bound>,
}

/// What happened to a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Appended {
    /// The message is on the disk.
    Saved,
    /// The message is lost because the disk has too little space. The recording can continue and
    /// the capture counts the loss.
    Lost,
}

/// A capture that records.
///
/// A recording that does not reach the end of [`finish`](Self::finish) keeps its files, so that the
/// next start of the store can recover them.
#[derive(Debug)]
pub struct Recording {
    /// The catalog and the files.
    catalog: Arc<Catalog>,
    /// The source of the end time.
    clock: Arc<dyn Clock>,
    /// The facts from the start.
    start: CaptureStart,
    /// The time of the start.
    requested: UtcNanos,
    /// The state of each member.
    members: Vec<Member>,
}

/// The saved and the lost data of one member.
#[derive(Debug, Default)]
struct Member {
    /// The frames that samples can use.
    frames: HashSet<FrameId>,
    /// The stacks that samples can use.
    stacks: HashSet<StackId>,
    /// A dictionary is missing, so an unknown ID is not the fault of the worker.
    lost_dictionary: bool,
    /// The sequence of the last block, also when it is lost.
    last_sequence: u64,
    /// The saved blocks.
    blocks: Vec<BlockEntry>,
    /// The messages that the worker dropped.
    dropped_messages: u64,
    /// The messages that the store refused or could not save.
    lost_blocks: u64,
}

impl Member {
    /// Returns the error for an ID that no dictionary has.
    fn unknown_id(&self) -> EvidenceError {
        if self.lost_dictionary {
            EvidenceError::LowDisk
        } else {
            EvidenceError::Invalid("a message uses an unknown ID")
        }
    }
}

impl From<InvalidMessageError> for EvidenceError {
    fn from(error: InvalidMessageError) -> Self {
        Self::Invalid(error.0)
    }
}

/// Returns the directory of a capture in `staging` or `captures`.
pub(super) fn directory(parent: &str, workspace: &WorkspaceId, capture: &CaptureId) -> String {
    format!("{parent}/{workspace}/{capture}")
}

/// Returns whether a text from outside is short and has no private data such as a path.
fn is_label(text: &str) -> bool {
    matches!(text.len(), 1..=64)
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
}

impl Recording {
    /// Creates the directory and the rows of a new capture.
    pub(super) fn begin(
        catalog: Arc<Catalog>,
        clock: Arc<dyn Clock>,
        start: CaptureStart,
    ) -> Result<Self, EvidenceError> {
        if catalog.access() == Access::ReadOnly {
            return Err(EvidenceError::ReadOnly);
        }
        let processes: HashSet<_> = start
            .members
            .iter()
            .map(|bound| (&bound.target_id, bound.generation))
            .collect();
        if !matches!(start.members.len(), 1..=MAX_MEMBERS) || processes.len() != start.members.len()
        {
            return Err(EvidenceError::Invalid("the members are not valid"));
        }
        let mut versions = start.members.iter().map(|bound| &bound.runtime_version);
        if !is_label(&start.preset) || !versions.all(|version| is_label(version)) {
            return Err(EvidenceError::Invalid("a name or a version is not valid"));
        }

        let files = catalog.files();
        files.ensure_directory(&format!("staging/{}", start.workspace))?;
        // The end of the capture must not need a new directory, because the disk can be full then.
        files.ensure_directory(&format!("captures/{}", start.workspace))?;
        let staging = directory("staging", &start.workspace, &start.capture_id);
        files.create_directory(&staging)?;

        let requested = clock.utc();
        let added = catalog.write(WriteStep::Transaction, |transaction| {
            insert_capture(transaction, &start, requested)
        });
        if let Err(error) = added {
            // The directory is new, so it belongs to no other capture.
            let _ = files.remove_directory(&staging);
            return Err(match error {
                EvidenceError::Database(ffi::SQLITE_CONSTRAINT_PRIMARYKEY) => {
                    EvidenceError::AlreadyExists
                }
                error => error,
            });
        }
        let members = start.members.iter().map(|_| Member::default()).collect();
        Ok(Self {
            catalog,
            clock,
            start,
            requested,
            members,
        })
    }

    /// Returns a private directory for the raw trace of the worker. The end of the recording
    /// removes it.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory cannot be created.
    pub fn scratch_dir(&self) -> Result<PathBuf, EvidenceError> {
        let entry = format!("{}/{SCRATCH}", self.staging());
        self.catalog.files().ensure_directory(&entry)?;
        Ok(self.catalog.files().path(&entry))
    }

    /// Saves frames and stacks of a member. Keeps only the file name of each module.
    ///
    /// # Errors
    ///
    /// Returns an error when the dictionary breaks a rule or a file operation fails. The capture
    /// counts the dictionary as lost and the recording can continue.
    pub fn append_dictionary(
        &mut self,
        member: usize,
        dictionary: Dictionary,
    ) -> Result<Appended, EvidenceError> {
        let result = self.save_dictionary(member, dictionary);
        if let (Err(_), Some(member)) = (&result, self.members.get_mut(member)) {
            member.lost_dictionary = true;
        }
        self.count_loss(member, result)
    }

    /// Saves samples of a member.
    ///
    /// # Errors
    ///
    /// Returns an error when the block breaks a rule or a file operation fails. The capture counts
    /// the block as lost and the recording can continue.
    pub fn append_samples(
        &mut self,
        member: usize,
        samples: &SampleBlock,
    ) -> Result<Appended, EvidenceError> {
        let result = self.save_samples(member, samples);
        self.count_loss(member, result)
    }

    /// Counts the messages that the worker of a member dropped.
    ///
    /// # Errors
    ///
    /// Returns an error when the member does not exist or the gap ends before it starts.
    pub fn record_gap(&mut self, member: usize, gap: Gap) -> Result<(), EvidenceError> {
        let member = self
            .members
            .get_mut(member)
            .ok_or(EvidenceError::NotFound)?;
        let (first, last) = (gap.missing.first.get(), gap.missing.last.get());
        let dropped = last.checked_sub(first);
        let dropped = dropped.ok_or(EvidenceError::Invalid("the gap ends before it starts"))?;
        member.dropped_messages = member.dropped_messages.saturating_add(dropped + 1);
        Ok(())
    }

    /// Ends the capture and makes it visible. `ends` has one entry for each member.
    ///
    /// The result is [`CaptureState::Failed`] when no samples survived and data is missing. The
    /// store then keeps no files.
    ///
    /// # Errors
    ///
    /// Returns an error when an end does not fit its member, or when a file operation or the
    /// database fails. The catalog then still says that the capture records, and the next start of
    /// the store recovers it.
    pub fn finish(self, ends: Vec<MemberEnd>) -> Result<CaptureState, EvidenceError> {
        let finished = self.clock.utc();
        let members = self.manifest_members(ends)?;
        let state = state_of(&members);
        let files = self.catalog.files();
        let staging = self.staging();
        if state == CaptureState::Failed {
            // The row comes first. Files without a row that records are easy to remove later, but a
            // row that records without its files looks like a lost capture.
            self.commit(state, finished, None)?;
            let _ = files.remove_directory(&staging);
            return Ok(state);
        }

        let start = &self.start;
        let manifest = Manifest {
            format: manifest::FORMAT,
            workspace: start.workspace.clone(),
            capture_id: start.capture_id.clone(),
            revision: 1,
            state,
            preset: start.preset.clone(),
            duration_limit_ns: start.duration_limit,
            requested: self.requested,
            finished,
            engine_version: env!("CARGO_PKG_VERSION").to_owned(),
            worker_version: start.worker_version,
            members,
        };
        let content = serde_json::to_vec(&manifest);
        let content = content.map_err(|_| EvidenceError::Invalid("no JSON form"))?;
        // A raw trace can hold private data, so it must not move to the finished captures.
        files.remove_directory(&format!("{staging}/{SCRATCH}"))?;
        files.publish_file(
            WriteStep::WriteManifest,
            &format!("{staging}/{}", manifest::file_name(manifest.revision)),
            &content,
        )?;
        files.before_write(WriteStep::MoveCapture, 0)?;
        let captured = directory("captures", &start.workspace, &start.capture_id);
        files.rename(&staging, &captured)?;
        self.commit(state, finished, Some((&manifest, sha256(&content))))?;
        Ok(state)
    }

    /// Returns the staging directory.
    fn staging(&self) -> String {
        directory("staging", &self.start.workspace, &self.start.capture_id)
    }

    /// Makes sure that a message is about a member of this capture.
    fn check_identity(
        &self,
        member: usize,
        generation: TargetGeneration,
        capture: &CaptureId,
    ) -> Result<(), EvidenceError> {
        let bound = self.start.members.get(member);
        let bound = bound.ok_or(EvidenceError::NotFound)?;
        if bound.generation == generation && self.start.capture_id == *capture {
            Ok(())
        } else {
            Err(EvidenceError::Invalid("a message is for another recording"))
        }
    }

    /// Counts a message that is not on the disk. Only a full disk is an expected reason.
    fn count_loss(
        &mut self,
        member: usize,
        result: Result<(), EvidenceError>,
    ) -> Result<Appended, EvidenceError> {
        let Err(error) = result else {
            return Ok(Appended::Saved);
        };
        if let Some(member) = self.members.get_mut(member) {
            member.lost_blocks += 1;
        }
        match error {
            EvidenceError::LowDisk => Ok(Appended::Lost),
            error => Err(error),
        }
    }

    /// Checks and saves a dictionary.
    fn save_dictionary(
        &mut self,
        index: usize,
        mut dictionary: Dictionary,
    ) -> Result<(), EvidenceError> {
        self.check_identity(index, dictionary.generation, &dictionary.capture_id)?;
        dictionary.validate()?;
        let (frames, stacks) = (&dictionary.frames, &dictionary.stacks);
        let member = &self.members[index];
        let entries = [
            member.frames.len(),
            member.stacks.len(),
            frames.len(),
            stacks.len(),
        ];
        if entries.iter().sum::<usize>() > MAX_DICTIONARY_ENTRIES {
            return Err(EvidenceError::Invalid(
                "the dictionary has too many entries",
            ));
        }
        if frames.iter().any(|frame| member.frames.contains(&frame.id))
            || stacks.iter().any(|stack| member.stacks.contains(&stack.id))
        {
            return Err(EvidenceError::Invalid("a dictionary repeats an ID"));
        }
        // The lists are in the order of their IDs.
        let is_known = |stack: &Stack| {
            let frame = member.frames.contains(&stack.frame)
                || frames
                    .binary_search_by_key(&stack.frame, |it| it.id)
                    .is_ok();
            let parent = stack.parent.is_none_or(|parent| {
                member.stacks.contains(&parent)
                    || stacks.binary_search_by_key(&parent, |it| it.id).is_ok()
            });
            frame && parent
        };
        if !stacks.iter().all(is_known) {
            return Err(member.unknown_id());
        }

        for module in dictionary
            .frames
            .iter_mut()
            .filter_map(|it| it.module.as_mut())
        {
            // The directories of a path can hold the name of the user.
            if let Some(end) = module.rfind(['/', '\\']) {
                module.drain(..=end);
            }
        }
        self.save_block(index, (BlockKind::Dictionary, None, 0), &dictionary)?;
        let member = &mut self.members[index];
        member
            .frames
            .extend(dictionary.frames.iter().map(|it| it.id));
        member
            .stacks
            .extend(dictionary.stacks.iter().map(|it| it.id));
        Ok(())
    }

    /// Checks and saves samples.
    fn save_samples(&mut self, index: usize, block: &SampleBlock) -> Result<(), EvidenceError> {
        self.check_identity(index, block.generation, &block.capture_id)?;
        block.validate()?;
        // The check above makes sure that the clock can have the time of each sample.
        let time = |offset: &RelativeNanos| block.start.checked_add(*offset);
        let ends = block.offsets_ns.first().and_then(time);
        let Some((first, last)) = ends.zip(block.offsets_ns.last().and_then(time)) else {
            // There is nothing to save and nothing is missing.
            return Ok(());
        };
        let member = &self.members[index];
        if !block.stacks.iter().all(|id| member.stacks.contains(id)) {
            return Err(member.unknown_id());
        }
        // A range can never hold the last moment of the clock.
        let end = MonotonicNanos::new(last.get().saturating_add(1)).unwrap_or(last);
        let extent = TimeRange::new(first, end).ok();
        let samples = block.offsets_ns.len();
        self.save_block(index, (BlockKind::Samples, extent, samples), block)
    }

    /// Writes a block file.
    fn save_block<T: Serialize>(
        &mut self,
        index: usize,
        (kind, extent, samples): (BlockKind, Option<TimeRange>, usize),
        message: &T,
    ) -> Result<(), EvidenceError> {
        let staging = self.staging();
        let member = &mut self.members[index];
        if member.last_sequence == MAX_BLOCKS {
            return Err(EvidenceError::Invalid("the member has too many blocks"));
        }
        // A lost block uses its sequence, because a part of it can be on the disk.
        member.last_sequence += 1;
        let header = BlockHeader {
            format: 0,
            kind,
            member: index,
            sequence: member.last_sequence,
            extent,
            samples,
            raw_length: 0,
        };
        let (entry, content) = block::encode(header, message)?;
        self.catalog.files().publish_file(
            WriteStep::WriteBlock,
            &format!("{staging}/{}", entry.header.file_name()),
            &content,
        )?;
        member.blocks.push(entry);
        Ok(())
    }

    /// Joins the data of each member with its end.
    fn manifest_members(&self, ends: Vec<MemberEnd>) -> Result<Vec<ManifestMember>, EvidenceError> {
        if ends.len() != self.members.len() {
            return Err(EvidenceError::Invalid("each member needs one end"));
        }
        let mut members = Vec::new();
        for (index, end) in ends.into_iter().enumerate() {
            if let MemberEnd::Finished(finished) = &end {
                let Session::Capture { capture_id } = &finished.session else {
                    return Err(EvidenceError::Invalid("the end is for another session"));
                };
                self.check_identity(index, finished.generation, capture_id)?;
                if finished.start.monotonic > finished.end.monotonic {
                    return Err(EvidenceError::Invalid("the end is before the start"));
                }
            }
            let (bound, member) = (&self.start.members[index], &self.members[index]);
            members.push(ManifestMember {
                target_id: bound.target_id.clone(),
                generation: bound.generation,
                runtime_version: bound.runtime_version.clone(),
                bound: bound.anchor,
                end,
                dropped_messages: member.dropped_messages,
                lost_blocks: member.lost_blocks,
                blocks: member.blocks.clone(),
            });
        }
        Ok(members)
    }

    /// Writes the result and the block index in one transaction.
    fn commit(
        &self,
        state: CaptureState,
        finished: UtcNanos,
        manifest: Option<(&Manifest, [u8; 32])>,
    ) -> Result<(), EvidenceError> {
        let (workspace, capture) = (
            self.start.workspace.as_str(),
            self.start.capture_id.as_str(),
        );
        let revision = manifest.map(|(manifest, _)| manifest.revision as i64);
        let hash = manifest.map(|(_, hash)| hash);
        self.catalog.write(WriteStep::CommitCapture, |transaction| {
            let changed = transaction.execute(
                "UPDATE capture SET state = ?3, finished_utc_ns = ?4, revision = ?5,
                    manifest_sha256 = ?6
                 WHERE workspace_id = ?1 AND capture_id = ?2 AND state = 'recording'",
                params![
                    workspace,
                    capture,
                    state.as_str(),
                    finished.get(),
                    revision,
                    hash
                ],
            )?;
            if changed != 1 {
                return Err(EvidenceError::NotFound);
            }
            let members = manifest.map_or(&[][..], |(manifest, _)| &manifest.members);
            let mut update = transaction.prepare(
                "UPDATE member SET start_ns = ?4, end_ns = ?5
                 WHERE workspace_id = ?1 AND capture_id = ?2 AND member_index = ?3",
            )?;
            let mut insert = transaction.prepare(
                "INSERT INTO block (workspace_id, capture_id, member_index, sequence, kind,
                    start_ns, end_ns, samples, byte_length, sha256)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, unhex(?10))",
            )?;
            let ends = |extent: Option<TimeRange>| {
                extent.map(|it| (it.start().get(), it.end().get())).unzip()
            };
            for (index, member) in members.iter().enumerate() {
                let (start, end): (Option<i64>, Option<i64>) = ends(member.extent());
                update.execute(params![workspace, capture, index as i64, start, end])?;
                for BlockEntry {
                    header,
                    byte_length,
                    sha256,
                } in &member.blocks
                {
                    let (start, end): (Option<i64>, Option<i64>) = ends(header.extent);
                    insert.execute(params![
                        workspace,
                        capture,
                        index as i64,
                        header.sequence as i64,
                        header.kind.as_str(),
                        start,
                        end,
                        header.samples as i64,
                        *byte_length as i64,
                        sha256
                    ])?;
                }
            }
            Ok(())
        })
    }
}

/// Adds the rows of a capture that records.
fn insert_capture(
    transaction: &Transaction<'_>,
    start: &CaptureStart,
    requested: UtcNanos,
) -> Result<(), EvidenceError> {
    let (workspace, capture) = (start.workspace.as_str(), start.capture_id.as_str());
    transaction.execute(
        "INSERT INTO capture (workspace_id, capture_id, state, preset, duration_limit_ns,
            requested_utc_ns, engine_version, worker_major, worker_minor)
         VALUES (?1, ?2, 'recording', ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            workspace,
            capture,
            start.preset,
            start.duration_limit.get() as i64,
            requested.get(),
            env!("CARGO_PKG_VERSION"),
            start.worker_version.major,
            start.worker_version.minor,
        ],
    )?;
    for (index, bound) in start.members.iter().enumerate() {
        transaction.execute(
            "INSERT INTO member (workspace_id, capture_id, member_index, target_id, generation,
                runtime_version, bound_monotonic_ns, bound_utc_ns, bound_uncertainty_ns)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                workspace,
                capture,
                index as i64,
                bound.target_id.as_str(),
                bound.generation.get() as i64,
                bound.runtime_version,
                bound.anchor.monotonic.get(),
                bound.anchor.utc.get(),
                bound.anchor.uncertainty_ns.get() as i64,
            ],
        )?;
    }
    Ok(())
}

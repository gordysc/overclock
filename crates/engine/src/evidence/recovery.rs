//! The start after a crash: finishes what an engine left behind.
//!
//! A row that records belongs to a capture that did not end, because the store has no recordings
//! while it opens. Each step here gives the same result when the next start does it again, so a
//! crash during the recovery is the same as a crash before it.

use std::collections::BTreeSet;

use overclock_protocol::ids::{CaptureId, TargetId, WorkspaceId};
use overclock_protocol::units::{MonotonicNanos, RelativeNanos, TargetGeneration, UtcNanos};
use overclock_protocol::version::ProtocolVersion;
use overclock_protocol::worker::ClockAnchor;
use rusqlite::{Connection, OptionalExtension, params};

use super::block::{self, CaptureKey, sha256};
use super::catalog::Catalog;
use super::clock::Clock;
use super::context::Context;
use super::error::{Damage, EvidenceError};
use super::files::{PrivateFiles, WriteStep};
use super::manifest::{self, CaptureState, Manifest, ManifestMember, MemberEnd, state_of};
use super::recording::{self, MAX_BLOCKS, Member, SCRATCH};
use super::snapshot::{MAX_MANIFEST_BYTES, invalid_row};

#[cfg(test)]
pub(super) mod tests;

/// What an open did after a crash. It is empty after a normal end.
#[derive(Debug, Default)]
pub struct RecoveryReport {
    /// The captures that did not end.
    pub captures: Vec<RecoveredCapture>,
    /// The entries in `staging` and `captures` that the store does not know or could not remove.
    ///
    /// The store does not change them. The paths are relative to the data directory.
    pub left_alone: Vec<String>,
}

/// A capture that did not end before the engine stopped.
#[derive(Debug)]
pub struct RecoveredCapture {
    /// The capture.
    pub capture: CaptureKey,
    /// The new state. After an error, the capture still records and the next open tries again.
    pub result: Result<CaptureState, EvidenceError>,
    /// The files of the capture in `quarantine`, because they are not usable.
    pub quarantined: Vec<String>,
}

/// Recovers each capture that did not end and removes the files that nobody needs.
pub(super) fn run(catalog: &Catalog, clock: &dyn Clock) -> Result<RecoveryReport, EvidenceError> {
    let reader = catalog.reader()?;
    let mut report = RecoveryReport::default();
    for capture in unfinished(&reader)? {
        let result = recover(catalog, &reader, clock, &capture);
        let quarantine = capture.directory("quarantine");
        report.captures.push(RecoveredCapture {
            quarantined: names(catalog.files(), &quarantine).unwrap_or_default(),
            capture,
            result,
        });
    }
    for parent in ["staging", "captures"] {
        clean_up(catalog.files(), &reader, parent, &mut report.left_alone)?;
    }
    Ok(report)
}

/// Returns the captures that record.
fn unfinished(reader: &Connection) -> Result<Vec<CaptureKey>, EvidenceError> {
    let mut statement = reader.prepare(
        "SELECT workspace_id, capture_id FROM capture WHERE state = 'recording'
         ORDER BY workspace_id, capture_id",
    )?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.map(|row| {
        let (workspace, capture): (String, String) = row?;
        key(&workspace, &capture).ok_or_else(invalid_row)
    })
    .collect()
}

/// Returns the capture with these names, or `None` when one is not a valid ID.
fn key(workspace: &str, capture: &str) -> Option<CaptureKey> {
    Some(CaptureKey {
        workspace: WorkspaceId::new(workspace).ok()?,
        capture_id: CaptureId::new(capture).ok()?,
    })
}

/// Ends one capture with the files that survived.
fn recover(
    catalog: &Catalog,
    reader: &Connection,
    clock: &dyn Clock,
    capture: &CaptureKey,
) -> Result<CaptureState, EvidenceError> {
    let files = catalog.files();
    let Some(parent) = find(files, capture)? else {
        let failed = CaptureState::Failed;
        recording::commit(catalog, capture, (failed, clock.utc()), None)?;
        return Ok(failed);
    };
    let directory = capture.directory(parent);
    remove_temporary(files, &directory)?;

    let manifest_name = manifest::file_name(1);
    if let Some((manifest, hash)) = intact(files, capture, parent, &manifest_name)? {
        return recording::move_and_commit(catalog, parent, (&manifest, hash));
    }

    let mut manifest = load_row(reader, capture, clock.utc())?;
    let mut members: Vec<Member> = manifest.members.iter().map(|_| Member::default()).collect();
    // The order of the names is the order of the blocks in each member.
    for name in names(files, &directory)? {
        if !is_usable(files, capture, (parent, &name), &mut members)? {
            quarantine(files, capture, &directory, &name)?;
        }
    }
    // A broken block is still a loss when an earlier recovery moved it.
    let mut found: BTreeSet<_> = names(files, &directory)?.into_iter().collect();
    found.extend(names(files, &capture.directory("quarantine"))?);
    for (index, (member, facts)) in members.into_iter().zip(&mut manifest.members).enumerate() {
        let sequences = found.iter().filter_map(|name| block::position(name));
        let own = sequences.filter(|(member, _)| *member == index);
        let last = own.map(|(_, sequence)| sequence).max().unwrap_or(0);
        facts.lost_blocks = last
            .min(MAX_BLOCKS)
            .saturating_sub(member.blocks.len() as u64);
        facts.blocks = member.blocks;
        facts.context = facts.context.take().map(|context| {
            let start = context.range.start();
            let saved = member.intervals.iter().map(|it| it.end()).max();
            let end = saved.max(facts.extent().map(|it| it.end()));
            Context::new(start, end.unwrap_or(start), member.intervals)
        });
    }
    manifest.state = state_of(&manifest.members);
    if manifest.state == CaptureState::Failed {
        let result = (manifest.state, manifest.finished);
        recording::commit(catalog, capture, result, None)?;
        // The next start removes the directory when this does not work.
        let _ = files.remove_directory(&directory);
        return Ok(manifest.state);
    }
    recording::publish(catalog, parent, &manifest)
}

/// Returns the parent of the directory of a capture. A link or an open directory gives an error.
fn find(files: &PrivateFiles, capture: &CaptureKey) -> Result<Option<&'static str>, EvidenceError> {
    for parent in ["staging", "captures"] {
        if files.has_directory(&format!("{parent}/{}", capture.workspace))?
            && files.has_directory(&capture.directory(parent))?
        {
            return Ok(Some(parent));
        }
    }
    Ok(None)
}

/// Returns the names in a directory. A directory that does not exist has none.
///
/// The store never writes a name that is not UTF-8, so such a file does not belong to a capture.
fn names(files: &PrivateFiles, directory: &str) -> Result<Vec<String>, EvidenceError> {
    if !files.has_directory(directory)? {
        return Ok(Vec::new());
    }
    let names = files.list(directory)?.into_iter();
    Ok(names.filter_map(|name| name.into_string().ok()).collect())
}

/// Removes the raw trace and the files that were not complete.
fn remove_temporary(files: &PrivateFiles, directory: &str) -> Result<(), EvidenceError> {
    for name in names(files, directory)? {
        let path = format!("{directory}/{name}");
        if name == SCRATCH && files.has_directory(&path).is_ok() {
            files.remove_directory(&path)?;
        } else if name.ends_with(".tmp") && files.has_file(&path).is_ok() {
            files.before_write(WriteStep::RemoveFiles, 0)?;
            files.remove_file(&path)?;
        }
    }
    Ok(())
}

/// Returns the manifest and its checksum, when it and all of its blocks are correct.
///
/// As for a block, a manifest that the operating system cannot read now is an error.
fn intact(
    files: &PrivateFiles,
    capture: &CaptureKey,
    parent: &str,
    name: &str,
) -> Result<Option<(Manifest, [u8; 32])>, EvidenceError> {
    let path = format!("{}/{name}", capture.directory(parent));
    if !matches!(files.has_file(&path), Ok(true)) {
        return Ok(None);
    }
    let content = match files
        .read_file(&path, MAX_MANIFEST_BYTES)
        .map_err(Damage::from)
    {
        Ok(content) => content,
        Err(error @ Damage::Unreadable(_)) => return Err(EvidenceError::Damaged(error)),
        // The file is too large, or it is gone.
        Err(_) => return Ok(None),
    };
    let Ok(manifest) = manifest::decode(&content) else {
        return Ok(None);
    };
    if manifest.key() != *capture {
        return Ok(None);
    }
    for entry in manifest.members.iter().flat_map(|member| &member.blocks) {
        let block = open_block(files, capture, parent, &entry.header.file_name())?;
        if !block.is_some_and(|(found, _)| found == *entry) {
            return Ok(None);
        }
    }
    Ok(Some((manifest, sha256(&content))))
}

/// Reads a block, or returns `None` when it is not usable.
///
/// A block that the operating system cannot read now is an error, because it can still be correct.
fn open_block(
    files: &PrivateFiles,
    capture: &CaptureKey,
    parent: &str,
    name: &str,
) -> Result<Option<(block::BlockEntry, Vec<u8>)>, EvidenceError> {
    // A link has the wrong type, so the store never reads through it.
    if !matches!(
        files.has_file(&format!("{}/{name}", capture.directory(parent))),
        Ok(true)
    ) {
        return Ok(None);
    }
    match block::open(files, capture, parent, name) {
        Ok(block) => Ok(Some(block)),
        Err(error @ Damage::Unreadable(_)) => Err(EvidenceError::Damaged(error)),
        Err(_) => Ok(None),
    }
}

/// Adds a block to its member. Returns false when the block or an ID in it is not usable.
fn is_usable(
    files: &PrivateFiles,
    capture: &CaptureKey,
    (parent, name): (&str, &str),
    members: &mut [Member],
) -> Result<bool, EvidenceError> {
    let Some((entry, raw)) = open_block(files, capture, parent, name)? else {
        return Ok(false);
    };
    let member = members.get_mut(entry.header.member);
    Ok(member.is_some_and(|member| member.restore(entry, &raw).is_ok()))
}

/// Moves a file or a link out of a capture without a look at its content.
fn quarantine(
    files: &PrivateFiles,
    capture: &CaptureKey,
    directory: &str,
    name: &str,
) -> Result<(), EvidenceError> {
    // A full disk can be the reason for the crash, so the directories can use the reserve too.
    let step = WriteStep::Quarantine;
    let quarantine = capture.directory("quarantine");
    files.ensure_directory_for(step, &format!("quarantine/{}", capture.workspace))?;
    files.ensure_directory_for(step, &quarantine)?;
    files.before_write(step, 0)?;
    files.rename(
        &format!("{directory}/{name}"),
        &format!("{quarantine}/{name}"),
    )
}

/// Reads the facts from the start of a capture. The result has no blocks yet.
fn load_row(
    reader: &Connection,
    capture: &CaptureKey,
    finished: UtcNanos,
) -> Result<Manifest, EvidenceError> {
    let ids = [capture.workspace.as_str(), capture.capture_id.as_str()];
    let nanos = |nanos: i64| RelativeNanos::new(nanos as u64).map_err(|_| invalid_row());
    let utc = |nanos| UtcNanos::new(nanos).map_err(|_| invalid_row());
    let monotonic = |nanos| MonotonicNanos::new(nanos).map_err(|_| invalid_row());

    let (preset, limit, requested, engine_version, major, minor) = reader.query_row(
        "SELECT preset, duration_limit_ns, requested_utc_ns, engine_version, worker_major,
            worker_minor
         FROM capture WHERE workspace_id = ?1 AND capture_id = ?2",
        ids,
        |row| {
            let times: (i64, i64) = (row.get(1)?, row.get(2)?);
            Ok((
                row.get(0)?,
                times.0,
                times.1,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        },
    )?;
    let mut statement = reader.prepare(
        "SELECT target_id, generation, runtime_version, bound_monotonic_ns, bound_utc_ns,
            bound_uncertainty_ns, context_start_ns
         FROM member WHERE workspace_id = ?1 AND capture_id = ?2 ORDER BY member_index",
    )?;
    let mut rows = statement.query(ids)?;
    let mut members = Vec::new();
    while let Some(row) = rows.next()? {
        let generation = row.get::<_, i64>(1)? as u64;
        let context = row.get::<_, Option<i64>>(6)?.map(monotonic).transpose()?;
        members.push(ManifestMember {
            target_id: TargetId::new(row.get::<_, String>(0)?).map_err(|_| invalid_row())?,
            generation: TargetGeneration::new(generation).map_err(|_| invalid_row())?,
            runtime_version: row.get(2)?,
            bound: ClockAnchor {
                monotonic: monotonic(row.get(3)?)?,
                utc: utc(row.get(4)?)?,
                uncertainty_ns: nanos(row.get(5)?)?,
            },
            end: MemberEnd::Interrupted,
            // Only the engine that stopped knew the number.
            dropped_messages: None,
            lost_blocks: 0,
            context: context.map(|start| Context::new(start, start, Vec::new())),
            blocks: Vec::new(),
        });
    }
    Ok(Manifest {
        format: manifest::FORMAT,
        workspace: capture.workspace.clone(),
        capture_id: capture.capture_id.clone(),
        revision: 1,
        state: CaptureState::Recording,
        preset,
        duration_limit_ns: nanos(limit)?,
        requested: utc(requested)?,
        finished,
        engine_version,
        worker_version: ProtocolVersion { major, minor },
        members,
    })
}

/// Removes the directories in `parent` that no capture needs.
///
/// A name that is not a valid ID, a link and a finished capture without a row stay, because the
/// store did not make them or cannot know their use.
fn clean_up(
    files: &PrivateFiles,
    reader: &Connection,
    parent: &str,
    left_alone: &mut Vec<String>,
) -> Result<(), EvidenceError> {
    for workspace in files.list(parent)? {
        let workspace = workspace.to_string_lossy();
        let path = format!("{parent}/{workspace}");
        let is_ours =
            WorkspaceId::new(&*workspace).is_ok() && matches!(files.has_directory(&path), Ok(true));
        let Some(captures) = is_ours.then(|| files.list(&path).ok()).flatten() else {
            left_alone.push(path);
            continue;
        };
        for capture in captures {
            let path = format!("{path}/{}", capture.to_string_lossy());
            let key = capture
                .to_str()
                .and_then(|capture| key(&workspace, capture));
            let is_ours = matches!(files.has_directory(&path), Ok(true));
            let Some(key) = key.filter(|_| is_ours) else {
                left_alone.push(path);
                continue;
            };
            let is_done = match state(reader, &key)? {
                // The recovery could not end this one. The next start needs the files.
                Some(CaptureState::Recording) => continue,
                Some(CaptureState::Failed) => true,
                Some(_) if parent == "captures" => continue,
                Some(_) => true,
                None => parent == "staging",
            };
            if !is_done || files.remove_directory(&path).is_err() {
                left_alone.push(path);
            }
        }
    }
    Ok(())
}

/// Returns the state of a capture in the catalog.
fn state(reader: &Connection, capture: &CaptureKey) -> Result<Option<CaptureState>, EvidenceError> {
    let sql = "SELECT state FROM capture WHERE workspace_id = ?1 AND capture_id = ?2";
    let ids = params![capture.workspace.as_str(), capture.capture_id.as_str()];
    let name: Option<String> = reader.query_row(sql, ids, |row| row.get(0)).optional()?;
    name.map(|name| CaptureState::from_name(&name).ok_or_else(invalid_row))
        .transpose()
}

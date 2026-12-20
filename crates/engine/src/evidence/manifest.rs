//! The manifest: the complete description of one revision of a capture.

use overclock_protocol::ids::{CaptureId, TargetId, WorkspaceId};
use overclock_protocol::units::{Count, RelativeNanos, TargetGeneration, UtcNanos};
use overclock_protocol::version::ProtocolVersion;
use overclock_protocol::worker::{ClockAnchor, FaultCode, Finished, Outcome};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use super::block::{self, BlockEntry, BlockKind, CaptureKey, hex, sha256};
use super::context::Context;
use super::error::{Damage, EvidenceError};
use super::range::{self, TimeRange};

/// The version of the manifest format.
pub(super) const FORMAT: u32 = 1;

/// The progress or the result of a capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureState {
    /// The capture did not end yet.
    Recording,
    /// All members are complete.
    Ready,
    /// Some data is missing, and at least one member has samples or counters.
    Partial,
    /// Data is missing, and no samples and no counters survived.
    Failed,
}

impl CaptureState {
    /// All states.
    const ALL: [Self; 4] = [Self::Recording, Self::Ready, Self::Partial, Self::Failed];

    /// Returns the name in the catalog.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Ready => "ready",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }

    /// Returns the state with a name from the catalog.
    pub(super) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == name)
    }
}

/// One revision of a capture. It never changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The version of this format.
    pub format: u32,
    /// The workspace that can read the capture.
    pub workspace: WorkspaceId,
    /// The capture.
    pub capture_id: CaptureId,
    /// The number of this revision. The first one is 1.
    pub revision: u64,
    /// The result.
    pub state: CaptureState,
    /// The name of the settings.
    pub preset: String,
    /// The longest time that the capture was allowed to record.
    pub duration_limit_ns: RelativeNanos,
    /// The time of the request.
    pub requested: UtcNanos,
    /// The time when the store had all data.
    pub finished: UtcNanos,
    /// The version of Overclock that wrote the capture.
    pub engine_version: String,
    /// The protocol version of the worker.
    pub worker_version: ProtocolVersion,
    /// The recorded processes.
    pub members: Vec<ManifestMember>,
}

impl Manifest {
    /// Returns the capture that the manifest is about.
    pub(super) fn key(&self) -> CaptureKey {
        CaptureKey {
            workspace: self.workspace.clone(),
            capture_id: self.capture_id.clone(),
        }
    }
}

/// One recorded process of a capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestMember {
    /// The target.
    pub target_id: TargetId,
    /// The generation of the target.
    pub generation: TargetGeneration,
    /// The runtime version that the process reported.
    pub runtime_version: String,
    /// The clocks when the worker attached.
    pub bound: ClockAnchor,
    /// The end, with the clocks and the lost events that the worker reported.
    pub end: MemberEnd,
    /// The messages that the worker dropped. Absent when the number is unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped_messages: Option<u64>,
    /// The messages that the store refused or could not save. After an interruption, these are only
    /// the blocks that are missing or broken in front of the last block that the store found.
    pub lost_blocks: u64,
    /// The time of the saved counters. Absent in a capture of version 1 of the catalog.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<Context>,
    /// The saved blocks in the order of their sequence.
    pub blocks: Vec<BlockEntry>,
}

/// The end of the recording of one member.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberEnd {
    /// The session of the worker ended.
    Finished(Finished),
    /// The worker or the target failed first.
    Faulted(FaultCode),
    /// The engine stopped during the recording. A later start recovered the saved blocks.
    Interrupted,
}

impl ManifestMember {
    /// Returns whether no data is known to be missing.
    ///
    /// An unknown number of lost events does not change the result. A reader can see in
    /// [`end`](Self::end) that the number is absent.
    pub fn is_complete(&self) -> bool {
        let MemberEnd::Finished(finished) = &self.end else {
            return false;
        };
        finished.outcome == Outcome::Complete
            && finished.events_lost.is_none_or(|lost| lost == Count::MIN)
            && self.dropped_messages == Some(0)
            && self.lost_blocks == 0
    }

    /// Returns the time from the first saved sample to just after the last one.
    pub fn extent(&self) -> Option<TimeRange> {
        let headers = self.blocks.iter().map(|block| &block.header);
        let samples = headers.filter(|header| header.kind == BlockKind::Samples);
        let extents: Vec<_> = samples.filter_map(|header| header.extent).collect();
        range::span(&extents)
    }

    /// Returns whether a block has samples or counters.
    fn has_evidence(&self) -> bool {
        self.blocks
            .iter()
            .any(|block| block.header.extent.is_some())
    }
}

/// The content of a manifest file. The checksum shows damage also before the catalog has the
/// checksum of the file.
#[derive(Serialize, Deserialize)]
struct Sealed<'a> {
    /// The SHA-256 of `manifest` in hexadecimal digits.
    sha256: String,
    /// The JSON of the manifest.
    #[serde(borrow)]
    manifest: &'a RawValue,
}

/// Creates the content of a manifest file.
pub(super) fn encode(manifest: &Manifest) -> Result<Vec<u8>, EvidenceError> {
    let seal = || {
        let manifest = serde_json::value::to_raw_value(manifest)?;
        let sha256 = hex(&sha256(manifest.get().as_bytes()));
        serde_json::to_vec(&Sealed {
            sha256,
            manifest: &manifest,
        })
    };
    seal().map_err(|_| EvidenceError::Invalid("no JSON form"))
}

/// Checks the content of a manifest file.
pub(super) fn decode(file: &[u8]) -> Result<Manifest, Damage> {
    let sealed: Sealed<'_> = serde_json::from_slice(file).map_err(|_| Damage::Corrupt)?;
    let json = sealed.manifest.get().as_bytes();
    if hex(&sha256(json)) != sealed.sha256 {
        return Err(Damage::Corrupt);
    }
    block::parse(json, FORMAT)
}

/// Returns the state of a capture with these members.
pub(super) fn state_of(members: &[ManifestMember]) -> CaptureState {
    if members.iter().all(ManifestMember::is_complete) {
        CaptureState::Ready
    } else if members.iter().any(ManifestMember::has_evidence) {
        CaptureState::Partial
    } else {
        CaptureState::Failed
    }
}

/// Returns the name of a manifest in the directory of its capture.
pub(super) fn file_name(revision: u64) -> String {
    format!("manifest-{revision:06}.json")
}

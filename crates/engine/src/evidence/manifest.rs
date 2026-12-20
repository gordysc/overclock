//! The manifest: the complete description of one revision of a capture.

use overclock_protocol::ids::{CaptureId, TargetId, WorkspaceId};
use overclock_protocol::units::{Count, RelativeNanos, TargetGeneration, UtcNanos};
use overclock_protocol::version::ProtocolVersion;
use overclock_protocol::worker::{ClockAnchor, FaultCode, Finished, Outcome};
use serde::{Deserialize, Serialize};

use super::block::BlockEntry;
use super::range::TimeRange;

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
    /// Some data is missing, and at least one member has samples.
    Partial,
    /// No samples survived.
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
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the reading part of #9 uses it")
    )]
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
    /// The messages that the worker dropped.
    pub dropped_messages: u64,
    /// The messages that the store refused or could not save.
    pub lost_blocks: u64,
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
            && self.dropped_messages == 0
            && self.lost_blocks == 0
    }

    /// Returns the time from the first saved sample to just after the last one.
    pub fn extent(&self) -> Option<TimeRange> {
        let extents = || self.blocks.iter().filter_map(|block| block.header.extent);
        let start = extents().map(TimeRange::start).min()?;
        let end = extents().map(TimeRange::end).max()?;
        TimeRange::new(start, end).ok()
    }
}

/// Returns the state of a capture with these members.
pub(super) fn state_of(members: &[ManifestMember]) -> CaptureState {
    if members.iter().all(ManifestMember::is_complete) {
        CaptureState::Ready
    } else if members.iter().any(|member| member.extent().is_some()) {
        CaptureState::Partial
    } else {
        CaptureState::Failed
    }
}

/// Returns the name of a manifest in the directory of its capture.
pub(super) fn file_name(revision: u64) -> String {
    format!("manifest-{revision:06}.json")
}

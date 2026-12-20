//! Sanitized evidence storage, time range queries and retention.

mod block;
mod catalog;
mod clock;
mod context;
mod directory;
mod error;
mod files;
mod live;
mod manifest;
mod range;
mod recording;
mod recovery;
mod snapshot;
mod store;

pub use block::{BlockEntry, BlockHeader, BlockKind, CaptureKey};
pub use clock::{Clock, SystemClock};
pub use context::Context;
pub use directory::DataDirectory;
pub use error::{Damage, EvidenceError};
pub use files::{Disk, SystemDisk, WriteStep};
pub use live::{
    LiveEntry, LiveLimits, LivePayload, LiveQuery, LiveRevision, LiveRing, LiveSnapshot, StreamKey,
};
pub use manifest::{CaptureState, Manifest, ManifestMember, MemberEnd};
pub use range::{InvalidTimeRangeError, TimeRange};
pub use recording::{Appended, CaptureStart, Recording};
pub use recovery::{RecoveredCapture, RecoveryReport};
pub use snapshot::{CaptureSnapshot, CaptureSummary, DamagedBlock};
pub use store::{Access, EvidenceStore, StoreOptions};

//! Sanitized evidence storage, time range queries and retention.

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the recording part of #9 uses it")
)]
mod block;
mod catalog;
mod clock;
mod directory;
mod error;
mod files;
mod live;
mod range;
mod store;

pub use block::{BlockEntry, BlockHeader, BlockKind};
pub use clock::{Clock, SystemClock};
pub use directory::DataDirectory;
pub use error::{Damage, EvidenceError};
pub use files::{Disk, SystemDisk, WriteStep};
pub use live::{
    LiveEntry, LiveLimits, LivePayload, LiveQuery, LiveRevision, LiveRing, LiveSnapshot, StreamKey,
};
pub use range::{InvalidTimeRangeError, TimeRange};
pub use store::{Access, EvidenceStore, StoreOptions};

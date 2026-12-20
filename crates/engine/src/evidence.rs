//! Sanitized evidence storage, time range queries and retention.

mod catalog;
mod clock;
mod directory;
mod error;
mod files;
mod live;
mod range;
mod store;

pub use clock::{Clock, SystemClock};
pub use directory::DataDirectory;
pub use error::EvidenceError;
pub use files::{Disk, SystemDisk, WriteStep};
pub use live::{
    LiveEntry, LiveLimits, LivePayload, LiveQuery, LiveRevision, LiveRing, LiveSnapshot, StreamKey,
};
pub use range::{InvalidTimeRangeError, TimeRange};
pub use store::{Access, EvidenceStore, StoreOptions};

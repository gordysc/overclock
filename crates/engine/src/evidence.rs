//! Sanitized evidence storage, time range queries and retention.

mod clock;
mod live;
mod range;

pub use clock::{Clock, SystemClock};
pub use live::{
    LiveEntry, LiveLimits, LivePayload, LiveQuery, LiveRevision, LiveRing, LiveSnapshot, StreamKey,
};
pub use range::{InvalidTimeRangeError, TimeRange};

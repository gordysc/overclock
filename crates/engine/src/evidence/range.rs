//! Ranges on the monotonic clock of one machine.

use overclock_protocol::units::MonotonicNanos;
use serde::{Deserialize, Serialize};

/// A range of time with its start and without its end.
///
/// Two ranges that touch therefore share no moment. A range with an equal start and end is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "Ends")]
pub struct TimeRange {
    /// The first moment in the range.
    start: MonotonicNanos,
    /// The first moment after the range.
    end: MonotonicNanos,
}

/// The fields of a range before the check.
#[derive(Deserialize)]
struct Ends {
    /// The first moment in the range.
    start: MonotonicNanos,
    /// The first moment after the range.
    end: MonotonicNanos,
}

impl TryFrom<Ends> for TimeRange {
    type Error = InvalidTimeRangeError;

    fn try_from(ends: Ends) -> Result<Self, Self::Error> {
        Self::new(ends.start, ends.end)
    }
}

/// The range ends before it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the time range ends at {} before its start at {}", end.get(), start.get())]
pub struct InvalidTimeRangeError {
    /// The refused start.
    start: MonotonicNanos,
    /// The refused end.
    end: MonotonicNanos,
}

impl TimeRange {
    /// Creates the range from `start` up to, but not including, `end`.
    ///
    /// # Errors
    ///
    /// Returns an error when `end` is before `start`.
    pub fn new(start: MonotonicNanos, end: MonotonicNanos) -> Result<Self, InvalidTimeRangeError> {
        let error = InvalidTimeRangeError { start, end };
        (start <= end).then_some(Self { start, end }).ok_or(error)
    }

    /// Returns the first moment in the range.
    pub const fn start(self) -> MonotonicNanos {
        self.start
    }

    /// Returns the first moment after the range.
    pub const fn end(self) -> MonotonicNanos {
        self.end
    }

    /// Returns whether the interval from `start` up to `end` has a moment in this range.
    ///
    /// An interval with an equal start and end is one moment. An empty range has no moment.
    pub(super) fn overlaps(self, start: i64, end: i64) -> bool {
        let (first, after) = (self.start.get(), self.end.get());
        first < after && start < after && (end > first || start >= first)
    }
}

/// Returns the range from the first start to the last end, or `None` without ranges.
pub(super) fn span(ranges: &[TimeRange]) -> Option<TimeRange> {
    let start = ranges.iter().map(|range| range.start).min()?;
    let end = ranges.iter().map(|range| range.end).max()?;
    Some(TimeRange { start, end })
}

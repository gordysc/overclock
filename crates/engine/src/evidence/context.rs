//! The live counters that a capture keeps, so that the live ring can forget them.
//!
//! A capture copies the counters of each member in two parts. The start saves the last
//! [`LEAD_IN`], and the end saves what arrived since then.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use overclock_protocol::frame::MAX_PAYLOAD_BYTES;
use overclock_protocol::units::{MonotonicNanos, Unit};
use overclock_protocol::worker::{Counters, Reading};
use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

use super::block::CaptureKey;
use super::error::EvidenceError;
use super::live::{LiveEntry, LivePayload};
use super::range::TimeRange;

#[cfg(test)]
pub(super) mod tests;

/// The time before the request of a capture that its context covers.
const LEAD_IN: Duration = Duration::from_secs(60);

/// The time that the counters of a member cover in a capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    /// The time from 60 seconds before the request to the end of the recording.
    pub range: TimeRange,
    /// The parts of `range` without saved counters, in order. The live ring did not have them, or
    /// the store could not save them.
    pub missing: Vec<TimeRange>,
}

impl Context {
    /// Finds the missing parts between the intervals that the capture saved.
    pub(super) fn new(
        start: MonotonicNanos,
        end: MonotonicNanos,
        mut intervals: Vec<TimeRange>,
    ) -> Self {
        // A worker can report an end before the lead-in. The range is then empty.
        let end = end.max(start);
        let range = |from, to| TimeRange::new(from, to).expect("the caller has the order");
        intervals.sort_by_key(|interval| interval.start());
        let mut missing = Vec::new();
        let mut covered = start;
        for interval in intervals {
            let next = interval.start().min(end);
            if covered < next {
                missing.push(range(covered, next));
            }
            covered = covered.max(interval.end());
        }
        if covered < end {
            missing.push(range(covered, end));
        }
        Self {
            range: range(start, end),
            missing,
        }
    }
}

/// Returns the start of the lead-in of a capture that starts now.
pub(super) fn lead_in(now: MonotonicNanos) -> MonotonicNanos {
    let start = now.get().saturating_sub_unsigned(LEAD_IN.as_nanos() as u64);
    MonotonicNanos::new(start.max(0)).expect("the time is not negative")
}

/// Returns the time of counters. An interval without a length covers one nanosecond.
pub(super) fn interval(counters: &Counters) -> TimeRange {
    let end = counters.start.checked_add(counters.duration_ns);
    let end = end.map_or(i64::MAX, MonotonicNanos::get);
    let end = end.max(counters.start.get().saturating_add(1));
    let end = MonotonicNanos::new(end).expect("the end is after the start");
    TimeRange::new(counters.start, end).expect("the end is after the start")
}

/// Returns the times of all counters.
pub(super) fn intervals<'a>(
    items: impl IntoIterator<Item = &'a LivePayload>,
) -> impl Iterator<Item = TimeRange> {
    items.into_iter().filter_map(|item| match item {
        LivePayload::Counters(counters) => Some(interval(counters)),
        LivePayload::Gap(_) => None,
    })
}

/// Splits entries so that the JSON list of each part fits in one block.
pub(super) fn parts(entries: &[Arc<LiveEntry>]) -> Vec<Range<usize>> {
    let mut parts = Vec::new();
    let (mut start, mut bytes) = (0, 0);
    for (index, entry) in entries.iter().enumerate() {
        // One more byte for the comma or a bracket. An entry that is too large gets its own part,
        // which the block then refuses.
        let size = serde_json::to_vec(entry.payload()).map_or(MAX_PAYLOAD_BYTES, |it| it.len()) + 1;
        if bytes + size + 1 > MAX_PAYLOAD_BYTES && index > start {
            parts.push(start..index);
            (start, bytes) = (index, 0);
        }
        bytes += size;
    }
    if start < entries.len() {
        parts.push(start..entries.len());
    }
    parts
}

/// Returns the number of values, also of the ones that are missing.
pub(super) fn values<'a>(items: impl IntoIterator<Item = &'a LivePayload>) -> usize {
    let values = items.into_iter().map(|item| match item {
        LivePayload::Counters(counters) => counters.counters.len(),
        LivePayload::Gap(_) => 0,
    });
    values.sum()
}

/// Adds the rows for the content of one context block.
pub(super) fn insert_metrics(
    transaction: &Transaction<'_>,
    capture: &CaptureKey,
    (member, sequence): (usize, u64),
    items: &[LivePayload],
) -> Result<(), EvidenceError> {
    let mut insert = transaction.prepare_cached(
        "INSERT INTO metric (workspace_id, capture_id, member_index, sequence, position, metric,
            unit, start_ns, duration_ns, validity, value)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
    )?;
    let counters = items.iter().filter_map(|item| match item {
        LivePayload::Counters(counters) => Some(counters),
        LivePayload::Gap(_) => None,
    });
    let values = counters.flat_map(|it| it.counters.iter().map(move |counter| (it, counter)));
    for (position, (interval, counter)) in values.enumerate() {
        let (validity, value) = match counter.reading {
            Reading::Valid { value } => ("valid", Some(value.get())),
            Reading::Reset => ("reset", None),
            Reading::Unavailable => ("unavailable", None),
        };
        insert.execute(params![
            capture.workspace.as_str(),
            capture.capture_id.as_str(),
            member as i64,
            sequence as i64,
            position as i64,
            counter.metric,
            unit_name(counter.unit),
            interval.start.get(),
            interval.duration_ns.get() as i64,
            validity,
            value,
        ])?;
    }
    Ok(())
}

/// Returns the name of a unit in the catalog. It is the name in the JSON of the worker.
const fn unit_name(unit: Unit) -> &'static str {
    match unit {
        Unit::Count => "count",
        Unit::CountPerSecond => "count_per_second",
        Unit::Bytes => "bytes",
        Unit::BytesPerSecond => "bytes_per_second",
        Unit::Cores => "cores",
        Unit::Percent => "percent",
        Unit::Milliseconds => "milliseconds",
        Unit::Nanoseconds => "nanoseconds",
    }
}

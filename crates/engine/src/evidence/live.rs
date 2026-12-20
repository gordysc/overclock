//! The live ring: the newest counters of all targets, in memory only.

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use overclock_protocol::ids::{TargetId, WorkspaceId};
use overclock_protocol::units::{MonotonicNanos, TargetGeneration};
use overclock_protocol::worker::{
    Counter, Counters, Gap, GenerationMismatchError, check_generation,
};
use serde::{Deserialize, Serialize};

use super::clock::{Clock, SystemClock};
use super::range::TimeRange;

/// The heap size of one slot of the ring.
const SLOT_BYTES: usize = size_of::<Arc<LiveEntry>>();

/// The heap size of an entry without the text and the counters that it owns. An `Arc` keeps two
/// counts beside its value.
const ENTRY_BYTES: usize = size_of::<LiveEntry>() + 2 * size_of::<usize>();

/// The number of slots that the ring reserves first. Later it doubles the number.
const FIRST_SLOTS: usize = 64;

/// The process that live data belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StreamKey {
    /// The workspace that can read the data.
    pub workspace: WorkspaceId,
    /// The target in that workspace.
    pub target: TargetId,
    /// The generation of the target.
    pub generation: TargetGeneration,
}

/// One message of a watch session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivePayload {
    /// The counter values of one interval. A value that is missing stays marked as missing.
    Counters(Counters),
    /// The worker dropped messages at this place in the stream.
    Gap(Gap),
}

/// A message in the ring. It never changes.
#[derive(Debug, PartialEq)]
pub struct LiveEntry {
    /// The position in the arrival order of the ring.
    sequence: u64,
    /// The time when the ring received the message.
    arrived: Instant,
    /// The process that the message is about.
    stream: StreamKey,
    /// The message.
    payload: LivePayload,
    /// The bytes that the entry counts against the limit, without its slot.
    charge: usize,
}

impl LiveEntry {
    /// Returns the position in the arrival order. All streams of a ring share one order.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Returns the message.
    pub fn payload(&self) -> &LivePayload {
        &self.payload
    }
}

/// The limits of a ring over all workspaces together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveLimits {
    /// The longest time that the ring keeps an entry after its arrival.
    pub max_age: Duration,
    /// The most bytes that the ring allocates, as requested from the allocator.
    pub max_bytes: usize,
}

impl Default for LiveLimits {
    /// Ten minutes and 128 MiB.
    fn default() -> Self {
        Self {
            max_age: Duration::from_secs(10 * 60),
            max_bytes: 128 * 1024 * 1024,
        }
    }
}

/// Selects entries of one stream.
#[derive(Debug, Clone, Copy)]
pub struct LiveQuery<'a> {
    /// The stream to read.
    pub stream: &'a StreamKey,
    /// The time that the entries must overlap.
    pub range: TimeRange,
    /// Skips the entries up to this position. Use [`LiveSnapshot::next`] of the page before.
    pub after: Option<u64>,
    /// The most entries to return.
    pub limit: NonZeroUsize,
}

/// Identifies the content that the ring holds of one stream.
///
/// Each new entry changes `newest` and each removed entry changes `oldest`. Two equal revisions of
/// a stream therefore have equal content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LiveRevision {
    /// The position of the oldest entry.
    pub oldest: u64,
    /// The position of the newest entry.
    pub newest: u64,
}

/// The result of a [`LiveQuery`].
///
/// A stream that the ring does not know, also because it is in another workspace, gives the default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveSnapshot {
    /// The entries in arrival order. They stay valid after the ring removes them.
    pub entries: Vec<Arc<LiveEntry>>,
    /// The position to continue after, when more entries match.
    pub next: Option<u64>,
    /// The content of the stream at the time of the query. `None` when the ring holds nothing.
    pub revision: Option<LiveRevision>,
    /// The start of the oldest counters that the ring holds of the stream.
    ///
    /// All data before it is missing, and a reader must show it as missing. `None` means that the
    /// ring has no counters.
    pub available_from: Option<MonotonicNanos>,
}

/// Keeps the newest messages of all watch sessions, up to an age and a size.
///
/// The ring removes the oldest entries first, whatever stream they belong to. An append costs O(1)
/// amortized, apart from the size of the message, because it removes each entry only one time. A
/// query reads each entry one time.
#[derive(Debug)]
pub struct LiveRing {
    /// The limits.
    limits: LiveLimits,
    /// The source of arrival times.
    clock: Arc<dyn Clock>,
    /// The entries.
    state: Mutex<State>,
}

/// The part of the ring that changes.
#[derive(Debug, Default)]
struct State {
    /// The entries in arrival order.
    entries: VecDeque<Arc<LiveEntry>>,
    /// The sum of the charges of `entries`.
    charged: usize,
    /// The position of the newest entry that ever arrived.
    last_sequence: u64,
}

impl Default for LiveRing {
    fn default() -> Self {
        Self::new(LiveLimits::default(), Arc::new(SystemClock))
    }
}

impl LiveRing {
    /// Creates an empty ring.
    pub fn new(limits: LiveLimits, clock: Arc<dyn Clock>) -> Self {
        Self {
            limits,
            clock,
            state: Mutex::default(),
        }
    }

    /// Adds a message and removes the oldest entries until the ring is in its limits again.
    ///
    /// A message that is larger than the whole limit also removes itself. The stream then starts
    /// after it, so a reader sees the missing time.
    ///
    /// # Errors
    ///
    /// Returns an error when the counters belong to another generation than `stream`.
    pub fn append(
        &self,
        stream: &StreamKey,
        payload: LivePayload,
    ) -> Result<(), GenerationMismatchError> {
        if let LivePayload::Counters(counters) = &payload {
            check_generation(stream.generation, Some(counters.generation))?;
        }
        // A clone has no spare capacity, which the types of the IDs would hide.
        let stream = stream.clone();
        let charge = ENTRY_BYTES + heap_bytes(&stream, &payload);

        let (mut state, arrived) = self.lock_current();
        state.last_sequence += 1;
        if state.make_room(charge, self.limits.max_bytes) {
            let sequence = state.last_sequence;
            state.charged += charge;
            state.entries.push_back(Arc::new(LiveEntry {
                sequence,
                arrived,
                stream,
                payload,
                charge,
            }));
        }
        Ok(())
    }

    /// Returns the entries of one stream that overlap a time range.
    ///
    /// Counters match when their interval has a moment in the range.
    ///
    /// A gap has no time of its own. It can hide data from the start of the counters before it to
    /// the end of the counters after it, and it matches when that span has a moment in the range.
    /// The span is open on a side without counters. A query that returns counters therefore also
    /// returns the gaps next to them.
    pub fn query(&self, query: &LiveQuery<'_>) -> LiveSnapshot {
        let (state, _) = self.lock_current();
        let limit = query.limit.get();
        let mut snapshot = LiveSnapshot::default();
        // One entry above the limit shows that there is a next page.
        let mut found: Vec<&Arc<LiveEntry>> = Vec::new();
        let is_wanted = |entry: &LiveEntry, found: usize| {
            found <= limit && query.after.is_none_or(|after| entry.sequence > after)
        };
        // `found` holds gaps from this index whose span is not complete yet.
        let mut open_gaps = 0;
        let mut previous = (0, 0);

        let in_stream = |entry: &&Arc<LiveEntry>| entry.stream == *query.stream;
        for entry in state.entries.iter().filter(in_stream) {
            let newest = entry.sequence;
            let revision = snapshot.revision.get_or_insert(LiveRevision {
                oldest: newest,
                newest,
            });
            revision.newest = newest;

            let LivePayload::Counters(counters) = &entry.payload else {
                if is_wanted(entry, found.len()) {
                    found.push(entry);
                }
                continue;
            };
            snapshot.available_from.get_or_insert(counters.start);
            let end = counters.start.checked_add(counters.duration_ns);
            let current = (
                counters.start.get(),
                end.map_or(i64::MAX, MonotonicNanos::get),
            );
            if !gap_overlaps(query.range, previous, current) {
                found.truncate(open_gaps);
            }
            if is_wanted(entry, found.len()) && query.range.overlaps(current.0, current.1) {
                found.push(entry);
            }
            open_gaps = found.len();
            previous = current;
        }
        if !gap_overlaps(query.range, previous, (i64::MAX, i64::MAX)) {
            found.truncate(open_gaps);
        }

        if found.len() > limit {
            found.truncate(limit);
            snapshot.next = found.last().map(|entry| entry.sequence);
        }
        snapshot.entries = found.into_iter().cloned().collect();
        snapshot
    }

    /// Locks the ring, removes the entries that are too old and returns the current time.
    ///
    /// Every access goes through here, so no caller sees an old entry. The lock comes before the
    /// clock, so that arrival times have the order of the entries.
    fn lock_current(&self) -> (MutexGuard<'_, State>, Instant) {
        let mut state = self.state.lock().expect("live ring lock poisoned");
        let now = self.clock.now();
        let is_old =
            |entry: &Arc<LiveEntry>| now.duration_since(entry.arrived) > self.limits.max_age;
        while state.entries.front().is_some_and(is_old) {
            state.remove_oldest();
        }
        (state, now)
    }
}

impl State {
    /// Removes the oldest entry. Returns false when there is none.
    fn remove_oldest(&mut self) -> bool {
        let Some(entry) = self.entries.pop_front() else {
            return false;
        };
        self.charged -= entry.charge;
        true
    }

    /// Removes old entries until one more with `charge` fits, and makes sure that it has a slot.
    ///
    /// Returns false when the entry does not fit in an empty ring.
    fn make_room(&mut self, charge: usize, max_bytes: usize) -> bool {
        loop {
            let slots = self.entries.capacity();
            let is_full = self.entries.len() == slots;
            let new_slots = if is_full {
                (2 * slots).max(FIRST_SLOTS)
            } else {
                0
            };
            // The old and the new slots both exist while the entries move.
            let bytes = self.charged + charge + (slots + new_slots) * SLOT_BYTES;
            if bytes <= max_bytes {
                if is_full {
                    self.entries.reserve_exact(new_slots - slots);
                }
                return true;
            }
            if !self.remove_oldest() {
                return false;
            }
        }
    }
}

/// Returns whether a gap between two intervals can hide data in `range`.
fn gap_overlaps(range: TimeRange, before: (i64, i64), after: (i64, i64)) -> bool {
    range.overlaps(before.0.min(after.0), before.1.max(after.1))
}

/// Returns the bytes that an entry owns outside of its own size, with spare capacity.
fn heap_bytes(stream: &StreamKey, payload: &LivePayload) -> usize {
    let ids = stream.workspace.as_str().len() + stream.target.as_str().len();
    let LivePayload::Counters(Counters { counters, .. }) = payload else {
        return ids;
    };
    let names: usize = counters.iter().map(|item| item.metric.capacity()).sum();
    ids + counters.capacity() * size_of::<Counter>() + names
}

//! Message order in one direction of one connection.

use serde::{Deserialize, Serialize};

use crate::units::{InvalidNumberError, MAX_JSON_INTEGER, integer_type};

integer_type!(
    /// The position of a message in one direction of a connection. The first message has 1.
    Sequence,
    1,
    MAX_JSON_INTEGER
);

impl Sequence {
    /// Returns the position of the next message, or `None` after the last valid position.
    pub fn next(self) -> Option<Self> {
        Self::new(self.get() + 1).ok()
    }
}

/// An inclusive range of messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SequenceRange {
    /// The first message in the range.
    pub first: Sequence,
    /// The last message in the range. It is never lower than `first` in a valid message.
    pub last: Sequence,
}

/// What a received sequence says about the messages before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum Observation {
    /// No message is missing.
    Contiguous,
    /// The sender dropped these messages and announced it.
    AnnouncedGap(SequenceRange),
    /// These messages are missing and the sender did not announce it.
    UnannouncedGap(SequenceRange),
    /// The sender announced a range that is not the missing one.
    MismatchedGap {
        /// The messages that are missing, if any.
        missing: Option<SequenceRange>,
        /// The messages that the sender announced.
        announced: SequenceRange,
    },
    /// The message is a duplicate or older than the last one. The receiver must ignore it.
    Stale,
}

/// Finds lost, repeated and reordered messages in one direction of a connection.
#[derive(Debug, Clone, Default)]
pub struct SequenceTracker {
    /// The highest sequence so far. `None` before the first message.
    last: Option<Sequence>,
}

impl SequenceTracker {
    /// Creates a tracker that expects the first message of a connection.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a message. `announced` is the range of a gap message and `None` for all others.
    ///
    /// A gap does not stop the tracker. It expects the message after `received` next.
    pub fn observe(&mut self, received: Sequence, announced: Option<SequenceRange>) -> Observation {
        // No message can follow `Sequence::MAX`, so then every message is stale.
        let expected = match self.last {
            None => Some(Sequence::MIN),
            Some(last) => last.next(),
        };
        let Some(first) = expected.filter(|expected| *expected <= received) else {
            return Observation::Stale;
        };
        self.last = Some(received);

        // The message before `received` is the last missing one when `received` is too high.
        let missing = Sequence::new(received.get() - 1)
            .ok()
            .filter(|last| *last >= first)
            .map(|last| SequenceRange { first, last });
        match (missing, announced) {
            (None, None) => Observation::Contiguous,
            (Some(missing), None) => Observation::UnannouncedGap(missing),
            (Some(missing), Some(announced)) if missing == announced => {
                Observation::AnnouncedGap(missing)
            }
            (missing, Some(announced)) => Observation::MismatchedGap { missing, announced },
        }
    }
}

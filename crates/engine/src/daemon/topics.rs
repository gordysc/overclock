//! Live state that clients can subscribe to.
//!
//! To add a topic:
//!
//! 1. Write the state as a type and implement [`TopicState`] for it.
//! 2. Implement [`Topic`]. `permits` decides who can see the state. `open` finds the workspace and
//!    the target, and calls [`Feed::new`] with the first state. It gives the [`Publisher`] to a job
//!    that publishes each change, and that ends on [`Publisher::closed`] or when the engine stops.
//! 3. Register the topic in `product_topics` in `daemon.rs`.
//!
//! The engine does the rest. All subscribers of one topic, workspace and target share one feed. It
//! stays open for 15 seconds after the last one leaves, so that a client can come back. At most 64
//! feeds wait like this, and one more closes at once. A slow client never delays `publish` or a
//! different client.

use std::collections::BTreeMap;
use std::io;
use std::mem;
use std::sync::{Arc, Mutex, MutexGuard};

use overclock_protocol::client::{ErrorCode, RequestError, Update, UpdateEnvelope};
use overclock_protocol::frame::MAX_PAYLOAD_BYTES;
use overclock_protocol::ids::{SubscriptionId, TargetId, WorkspaceId};
use overclock_protocol::message::encode;
use overclock_protocol::sequence::Sequence;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::access::Caller;
use super::requests::{RequestContext, error};

/// The most bytes of changes that wait for one subscriber, as JSON.
pub(super) const MAX_PENDING_BYTES: usize = 128 * 1024;

/// The part of the state that a client watches.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TopicScope {
    /// The workspace.
    pub workspace_id: WorkspaceId,
    /// The target, for a topic about one target.
    pub target_id: Option<TargetId>,
}

/// A kind of live state.
pub trait Topic: Send + Sync + 'static {
    /// The state that a client gets.
    type State: TopicState;

    /// Tells whether this caller can see this part of the state.
    ///
    /// The engine asks before each `open` and for each subscriber. There is no default, so a new
    /// topic cannot forget the scope of a grant.
    fn permits(&self, caller: &Caller, scope: &TopicScope) -> bool;

    /// Starts to produce the state. Write it as an `async fn`.
    ///
    /// Other callers can use the same feed later, so the state must not depend on the caller. The
    /// future is dropped when the request ends early. A different request that waits for the same
    /// state then calls `open` again.
    ///
    /// # Errors
    ///
    /// Returns [`not_found`] for an unknown workspace or target.
    fn open(
        &self,
        scope: &TopicScope,
        context: &RequestContext,
    ) -> impl Future<Output = Result<Feed<Self::State>, RequestError>> + Send;
}

/// A state that changes in steps.
///
/// The complete state must fit in one frame of 1 MiB. Otherwise `subscribe` fails.
pub trait TopicState: Clone + Serialize + DeserializeOwned + Send + 'static {
    /// One step, or several merged steps.
    type Changes: Clone + Serialize + DeserializeOwned + Send + 'static;

    /// Changes the state.
    fn apply(&mut self, changes: &Self::Changes);

    /// Adds `newer` to changes that a client did not get yet.
    ///
    /// The result must do the same as both steps in order. Its JSON must not be longer than the JSON
    /// of both steps. When only the last value of a key counts, replace the old one. Then a slow
    /// client never gets a gap.
    fn merge(pending: &mut Self::Changes, newer: Self::Changes);
}

/// Returns the error for a topic, a workspace or a target that does not exist.
///
/// A client that has no access gets the same error, so it cannot search for the objects of others.
pub fn not_found() -> RequestError {
    let message = "the topic, the workspace or the target does not exist";
    error(ErrorCode::NotFound, message)
}

/// The reading end of a state. The engine keeps it while somebody watches.
pub struct Feed<S: TopicState>(Arc<Shared<S>>);

/// The writing end of a state. Clones write to the same state.
///
/// When the last clone is dropped, each subscriber gets a gap. The next `subscribe` opens the topic
/// again.
#[derive(Clone)]
pub struct Publisher<S: TopicState>(Arc<LastPublisher<S>>);

/// Ends the state when no [`Publisher`] is left.
struct LastPublisher<S: TopicState>(Arc<Shared<S>>);

/// What the two ends share.
struct Shared<S: TopicState> {
    /// The state and its subscribers. Nothing waits or encodes a state while it has this lock.
    inner: Mutex<Inner<S>>,
    /// Tells the publishers that nobody watches.
    closed: CancellationToken,
}

/// The state and what each subscriber still has to get.
struct Inner<S: TopicState> {
    /// The current state.
    state: S,
    /// One slot for each subscriber. A slot replaces a queue, so its size has a limit.
    slots: BTreeMap<u64, Slot<S::Changes>>,
    /// The key of the next subscriber.
    next_key: u64,
    /// No publisher is left.
    ended: bool,
}

/// The place for the next update of one subscriber.
struct Slot<C> {
    /// The next update.
    pending: Pending<C>,
    /// Wakes the writer of the connection.
    wake: Arc<Notify>,
}

/// The next update of one subscriber.
enum Pending<C> {
    /// The subscriber has everything.
    Nothing,
    /// The subscriber needs the state at the time of the write.
    Snapshot,
    /// The subscriber needs these changes.
    Delta {
        /// All changes since the last update.
        changes: C,
        /// The length of the JSON of `changes`, or a higher value.
        bytes: usize,
    },
    /// The subscriber missed changes. Nothing follows.
    Gap,
}

impl<S: TopicState> Shared<S> {
    /// Locks the state.
    fn lock(&self) -> MutexGuard<'_, Inner<S>> {
        self.inner.lock().expect("lock poisoned")
    }
}

impl<S: TopicState> Feed<S> {
    /// Creates both ends of a state.
    pub fn new(state: S) -> (Publisher<S>, Self) {
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                state,
                slots: BTreeMap::new(),
                next_key: 0,
                ended: false,
            }),
            closed: CancellationToken::new(),
        });
        let publisher = Publisher(Arc::new(LastPublisher(Arc::clone(&shared))));
        (publisher, Self(shared))
    }

    /// Tells whether no publisher is left.
    pub(super) fn has_ended(&self) -> bool {
        self.0.lock().ended
    }

    /// Adds a subscriber, which first gets a snapshot. `wake` is called for each new update.
    pub(super) fn attach(&self, wake: Arc<Notify>) -> Subscriber<S> {
        let mut inner = self.0.lock();
        let key = inner.next_key;
        inner.next_key += 1;
        let pending = if inner.ended {
            Pending::Gap
        } else {
            Pending::Snapshot
        };
        inner.slots.insert(key, Slot { pending, wake });
        Subscriber {
            shared: Arc::clone(&self.0),
            key,
        }
    }
}

impl<S: TopicState> Drop for Feed<S> {
    fn drop(&mut self) {
        self.0.closed.cancel();
    }
}

impl<S: TopicState> Publisher<S> {
    /// Changes the state and tells each subscriber. It never waits for a client.
    ///
    /// # Panics
    ///
    /// Panics when a different thread panicked while it changed this state.
    pub fn publish(&self, changes: S::Changes) {
        let bytes = json_length(&changes);
        let mut inner = self.0.0.lock();
        inner.state.apply(&changes);
        for slot in inner.slots.values_mut() {
            slot.pending.add::<S>(&changes, bytes);
            slot.wake.notify_one();
        }
    }

    /// Waits until the engine closed the feed, because nobody watches any more.
    pub async fn closed(&self) {
        self.0.0.closed.cancelled().await;
    }
}

impl<S: TopicState> Drop for LastPublisher<S> {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.ended = true;
        for slot in inner.slots.values_mut() {
            slot.pending = Pending::Gap;
            slot.wake.notify_one();
        }
    }
}

impl<C: Clone + Serialize> Pending<C> {
    /// Adds changes whose JSON has `bytes` bytes.
    fn add<S: TopicState<Changes = C>>(&mut self, newer: &C, bytes: usize) {
        match self {
            // The snapshot will contain the changes. After a gap nothing follows.
            Self::Snapshot | Self::Gap => return,
            Self::Nothing => {
                *self = Self::Delta {
                    changes: newer.clone(),
                    bytes,
                };
            }
            Self::Delta {
                changes,
                bytes: pending,
            } => {
                S::merge(changes, newer.clone());
                *pending = pending.saturating_add(bytes);
            }
        }
        // The sum is an upper limit of the length and costs nothing. Only a sum that is too high
        // needs the real length, which is lower when a new value replaced an old one.
        if let Self::Delta { changes, bytes } = self
            && *bytes > MAX_PENDING_BYTES
        {
            *bytes = json_length(changes);
            if *bytes > MAX_PENDING_BYTES {
                // This also frees the changes.
                *self = Self::Gap;
            }
        }
    }
}

/// One subscriber of a feed. It leaves when the value is dropped.
pub(super) struct Subscriber<S: TopicState> {
    /// The state.
    shared: Arc<Shared<S>>,
    /// Its slot.
    key: u64,
}

/// An update that is ready to write.
pub(super) struct Ready {
    /// The frame payload.
    pub(super) payload: Vec<u8>,
    /// The update is a gap, so the subscription has ended.
    pub(super) last: bool,
}

/// The updates of one subscription, for a writer that does not know the type of the state.
pub(super) trait Updates: Send {
    /// Tells whether an update waits.
    fn is_pending(&self) -> bool;

    /// Takes the update that waits and encodes it.
    fn take(&mut self, id: &SubscriptionId, sequence: Sequence) -> Option<Ready>;

    /// Tells whether the current state fits in a frame.
    fn snapshot_fits(&self, id: &SubscriptionId) -> bool;
}

impl<S: TopicState> Updates for Subscriber<S> {
    fn is_pending(&self) -> bool {
        let inner = self.shared.lock();
        !matches!(inner.slots[&self.key].pending, Pending::Nothing)
    }

    fn take(&mut self, id: &SubscriptionId, sequence: Sequence) -> Option<Ready> {
        // The lock ends with this block. The publisher does not wait for the encoding.
        let update = {
            let mut inner = self.shared.lock();
            let slot = inner.slots.get_mut(&self.key)?;
            match mem::replace(&mut slot.pending, Pending::Nothing) {
                Pending::Nothing => return None,
                Pending::Snapshot => Update::Snapshot {
                    state: inner.state.clone(),
                },
                Pending::Delta { changes, .. } => Update::Delta { changes },
                Pending::Gap => Update::Gap,
            }
        };
        let last = matches!(update, Update::Gap);
        Some(match encode_update::<S>(id, sequence, update) {
            Some(payload) => Ready { payload, last },
            None => Ready {
                payload: encode_update::<S>(id, sequence, Update::Gap)?,
                last: true,
            },
        })
    }

    fn snapshot_fits(&self, id: &SubscriptionId) -> bool {
        let state = self.shared.lock().state.clone();
        encode_update::<S>(id, Sequence::MIN, Update::Snapshot { state }).is_some()
    }
}

impl<S: TopicState> Drop for Subscriber<S> {
    fn drop(&mut self) {
        self.shared.lock().slots.remove(&self.key);
    }
}

/// Encodes an update, or returns `None` when it does not fit in a frame.
fn encode_update<S: TopicState>(
    subscription_id: &SubscriptionId,
    sequence: Sequence,
    update: Update<S, S::Changes>,
) -> Option<Vec<u8>> {
    let envelope = UpdateEnvelope {
        subscription_id: subscription_id.clone(),
        sequence,
        update,
    };
    let payload = encode(&envelope).ok()?;
    (payload.len() <= MAX_PAYLOAD_BYTES).then_some(payload)
}

/// Returns the length of the JSON of `value` without keeping the text.
fn json_length(value: &impl Serialize) -> usize {
    /// Counts the bytes that it gets.
    struct Counter(usize);

    impl io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut counter = Counter(0);
    // A value without a JSON form can never reach a client. The highest length makes it a gap.
    match serde_json::to_writer(&mut counter, value) {
        Ok(()) => counter.0,
        Err(_) => usize::MAX,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keeps every line, so a slow subscriber must get a gap.
    impl TopicState for Vec<String> {
        type Changes = Self;

        fn apply(&mut self, _changes: &Self) {}

        fn merge(pending: &mut Self, newer: Self) {
            pending.extend(newer);
        }
    }

    /// Keeps the last value of each key, so a slow subscriber never misses anything.
    impl TopicState for BTreeMap<String, u64> {
        type Changes = Self;

        fn apply(&mut self, changes: &Self) {
            self.extend(changes.clone());
        }

        fn merge(pending: &mut Self, newer: Self) {
            pending.extend(newer);
        }
    }

    /// Returns a state with one subscriber that already has the snapshot.
    fn subscribed<S: TopicState + Default>() -> (Publisher<S>, Feed<S>, Subscriber<S>) {
        let (publisher, feed) = Feed::new(S::default());
        let mut subscriber = feed.attach(Arc::new(Notify::new()));
        assert!(take(&mut subscriber).0.contains("snapshot"));
        (publisher, feed, subscriber)
    }

    /// Takes the next update as text, and whether it is the last one.
    fn take<S: TopicState>(subscriber: &mut Subscriber<S>) -> (String, bool) {
        let id = SubscriptionId::new("s-1").unwrap();
        let ready = subscriber.take(&id, Sequence::MIN).expect("an update");
        (String::from_utf8(ready.payload).unwrap(), ready.last)
    }

    /// Returns the length of the changes that wait.
    fn pending_bytes<S: TopicState>(subscriber: &Subscriber<S>) -> usize {
        match &subscriber.shared.lock().slots[&subscriber.key].pending {
            Pending::Delta { changes, .. } => json_length(changes),
            _ => 0,
        }
    }

    #[test]
    fn changes_wait_up_to_the_limit_and_then_become_a_gap() {
        // `["` and `"]` take four bytes of a list with one line. A second line adds `","`.
        let line = |bytes: usize| vec!["a".repeat(bytes - 4)];
        for (excess, gap) in [(-1, false), (0, false), (1, true)] {
            let total = MAX_PENDING_BYTES.checked_add_signed(excess).unwrap();
            for parts in [vec![total], vec![1000, total - 1000 + 1]] {
                let (publisher, _feed, mut subscriber) = subscribed::<Vec<String>>();
                for &part in &parts {
                    publisher.publish(line(part));
                }
                let waiting = pending_bytes(&subscriber);
                assert_eq!(waiting, if gap { 0 } else { total }, "{excess} {parts:?}");

                // Nothing follows a gap, and the engine keeps nothing for it.
                if gap {
                    publisher.publish(line(10));
                    assert_eq!(pending_bytes(&subscriber), 0);
                }
                let (update, last) = take(&mut subscriber);
                assert_eq!(last, gap, "{excess} {parts:?}");
                assert_eq!(update.contains(r#""gap""#), gap, "{excess} {parts:?}");
            }
        }
    }

    #[test]
    fn a_subscriber_that_never_reads_costs_a_fixed_amount() {
        let (publisher, _feed, mut slow) = subscribed::<Vec<String>>();
        let mut highest = 0;
        for _ in 0..100_000 {
            publisher.publish(vec!["a".repeat(96)]);
            highest = highest.max(pending_bytes(&slow));
        }
        assert!(highest > MAX_PENDING_BYTES - 200, "{highest}");
        assert!(highest <= MAX_PENDING_BYTES, "{highest}");
        assert!(take(&mut slow).1, "a gap");

        // The same number of changes of one key needs the place of one change.
        let (publisher, _feed, mut slow) = subscribed::<BTreeMap<String, u64>>();
        for value in 0..100_000 {
            publisher.publish(BTreeMap::from([("key".to_owned(), value)]));
        }
        let (update, last) = take(&mut slow);
        assert!(!last && update.contains(r#"{"key":99999}"#), "{update}");
    }

    #[test]
    fn a_snapshot_has_all_changes_before_it_and_none_comes_again() {
        let (publisher, feed) = Feed::new(BTreeMap::new());
        let mut subscriber = feed.attach(Arc::new(Notify::new()));
        publisher.publish(BTreeMap::from([("a".to_owned(), 1)]));

        assert!(take(&mut subscriber).0.contains(r#""state":{"a":1}"#));
        assert!(!subscriber.is_pending());
    }
}

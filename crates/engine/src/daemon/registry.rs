//! Finds the topic of a subscription, shares its feed and closes feeds that nobody watches.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use overclock_protocol::client::{ErrorCode, RequestError, Subscribe};
use overclock_protocol::ids::{SubscriptionId, TopicName};
use overclock_protocol::sequence::Sequence;
use tokio::sync::{Notify, OnceCell, Semaphore, watch};
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

use super::access::Caller;
use super::requests::RequestContext;
use super::topics::{Feed, Ready, Subscriber, Topic, TopicScope, TopicState, Updates, not_found};

/// The time that a feed stays open after its last subscriber leaves.
const WATCH_GRACE: Duration = Duration::from_secs(15);

/// The most feeds of all topics that stay open without a subscriber.
///
/// This is enough for four clients that use all their subscriptions and lose their connections at
/// the same time. Without a limit, a client that subscribes to one scope after the other and leaves
/// each one could keep any number of producers running.
const MAX_UNWATCHED_FEEDS: usize = 64;

/// The topics of an engine.
pub struct Topics {
    /// The topics by name.
    by_name: HashMap<TopicName, Box<dyn AnyTopic>>,
    /// Has one permit for each feed that can stay open without a subscriber.
    unwatched: Arc<Semaphore>,
}

/// What a subscription gives, or the reason that it did not start.
type Subscribed = Result<Box<dyn Updates>, RequestError>;

/// A topic with any type of state, so that one map can hold them all.
trait AnyTopic: Send + Sync {
    /// Calls [`Topic::permits`].
    fn permits(&self, caller: &Caller, scope: &TopicScope) -> bool;

    /// Adds a subscriber and opens the feed if necessary.
    // A trait object cannot have an `async fn`. `Pin<Box<dyn Future>>` is the same by hand.
    fn subscribe<'a>(
        &'a self,
        scope: TopicScope,
        context: &'a RequestContext,
        wake: Arc<Notify>,
    ) -> Pin<Box<dyn Future<Output = Subscribed> + Send + 'a>>;
}

// A semaphore has no default number of permits, so `derive` cannot write this.
impl Default for Topics {
    fn default() -> Self {
        Self {
            by_name: HashMap::new(),
            unwatched: Arc::new(Semaphore::new(MAX_UNWATCHED_FEEDS)),
        }
    }
}

impl Topics {
    /// Adds a topic.
    ///
    /// # Panics
    ///
    /// Panics when a topic already has this name.
    pub fn register(&mut self, name: TopicName, topic: impl Topic) {
        let entries = Entries {
            by_scope: Arc::default(),
            unwatched: Arc::clone(&self.unwatched),
        };
        let previous = self
            .by_name
            .insert(name.clone(), Box::new(Registered { topic, entries }));
        assert!(previous.is_none(), "two topics have the name {name}");
    }

    /// Starts a subscription. Every refusal that could show what exists gives the same error.
    pub(super) async fn subscribe(
        &self,
        request: Subscribe,
        context: &RequestContext,
        wake: Arc<Notify>,
    ) -> Subscribed {
        let scope = TopicScope {
            workspace_id: request.workspace_id,
            target_id: request.target_id,
        };
        let topic = self.by_name.get(&request.topic);
        let topic = topic
            .filter(|topic| topic.permits(context.caller(), &scope))
            .ok_or_else(not_found)?;
        let subscribed = topic.subscribe(scope, context, wake).await;
        // A topic can give its own text. That text would show that the topic exists.
        subscribed.map_err(|error| match error.code {
            ErrorCode::NotFound => not_found(),
            _ => error,
        })
    }
}

/// A topic and its open feeds.
struct Registered<T: Topic> {
    /// The topic.
    topic: T,
    /// One entry for each scope that somebody watches.
    entries: Entries<T::State>,
}

/// The entries of one topic. Clones share the same map.
struct Entries<S: TopicState> {
    /// One entry for each scope that somebody watches or watched a short time ago.
    by_scope: Arc<Mutex<HashMap<TopicScope, Arc<Entry<S>>>>>,
    /// The permits of [`Topics`], which all topics share.
    unwatched: Arc<Semaphore>,
}

/// One feed that subscribers share.
struct Entry<S: TopicState> {
    /// The feed. If the request that opens it is dropped, the cell lets the next one try.
    feed: OnceCell<Feed<S>>,
    /// The number of requests and subscriptions that use the entry.
    holders: watch::Sender<usize>,
}

/// One use of an entry. It ends when the value is dropped.
struct Hold<S: TopicState>(Arc<Entry<S>>);

/// A subscription that keeps its entry open.
// Fields drop from top to bottom, so the subscriber leaves before the entry can close.
struct HeldSubscriber<S: TopicState> {
    /// The subscriber.
    subscriber: Subscriber<S>,
    /// The use of the entry.
    _hold: Hold<S>,
}

// `derive` would also demand `S: Clone`, which the `Arc` does not need.
impl<S: TopicState> Clone for Entries<S> {
    fn clone(&self) -> Self {
        Self {
            by_scope: Arc::clone(&self.by_scope),
            unwatched: Arc::clone(&self.unwatched),
        }
    }
}

impl<T: Topic> AnyTopic for Registered<T> {
    fn permits(&self, caller: &Caller, scope: &TopicScope) -> bool {
        self.topic.permits(caller, scope)
    }

    fn subscribe<'a>(
        &'a self,
        scope: TopicScope,
        context: &'a RequestContext,
        wake: Arc<Notify>,
    ) -> Pin<Box<dyn Future<Output = Subscribed> + Send + 'a>> {
        Box::pin(async move {
            let hold = self.entries.hold(&scope, context)?;
            let open = || self.topic.open(&scope, context);
            let feed = hold.0.feed.get_or_try_init(open).await?;
            let subscriber = feed.attach(wake);
            let held = HeldSubscriber {
                subscriber,
                _hold: hold,
            };
            // The annotation converts the concrete type to the trait object.
            let updates: Box<dyn Updates> = Box::new(held);
            Ok(updates)
        })
    }
}

impl<S: TopicState> Entries<S> {
    /// Locks the map.
    fn lock(&self) -> MutexGuard<'_, HashMap<TopicScope, Arc<Entry<S>>>> {
        self.by_scope.lock().expect("lock poisoned")
    }

    /// Uses the entry of a scope, or adds one.
    fn hold(&self, scope: &TopicScope, context: &RequestContext) -> Result<Hold<S>, RequestError> {
        let mut entries = self.lock();
        // A feed without a publisher cannot change again, so a new entry replaces it.
        if let Some(entry) = entries.get(scope)
            && !entry.feed.get().is_some_and(Feed::has_ended)
        {
            return Ok(Hold::new(entry));
        }
        let entry = Arc::new(Entry {
            feed: OnceCell::new(),
            holders: watch::Sender::new(0),
        });
        let hold = Hold::new(&entry);
        // As a job, the entry keeps the engine running until it closes.
        let job = |stop| {
            self.clone()
                .close_when_unused(scope.clone(), Arc::clone(&entry), stop)
        };
        context.jobs().accept(job)?;
        entries.insert(scope.clone(), entry);
        Ok(hold)
    }

    /// Removes the entry when nobody used it for [`WATCH_GRACE`], or when the engine stops.
    ///
    /// When [`MAX_UNWATCHED_FEEDS`] other feeds already wait, the entry has no grace period.
    async fn close_when_unused(
        self,
        scope: TopicScope,
        entry: Arc<Entry<S>>,
        stop: CancellationToken,
    ) {
        let mut holders = entry.holders.subscribe();
        loop {
            tokio::select! {
                _ = holders.wait_for(|count| *count == 0) => {}
                () = stop.cancelled() => break,
            }
            // Nobody can come back to a feed that did not open or that ended.
            let live = entry.feed.get().is_some_and(|feed| !feed.has_ended());
            // The permit returns at the end of this turn of the loop, after the entry is removed or
            // used again. `bool::then` does not take a permit for a feed that is not live.
            let permit = live.then(|| self.unwatched.try_acquire().ok()).flatten();
            let grace = if permit.is_some() {
                WATCH_GRACE
            } else {
                Duration::ZERO
            };
            tokio::select! {
                biased;
                () = stop.cancelled() => break,
                // Each new use starts a new grace period, also one that already ended again.
                _ = holders.changed() => continue,
                () = sleep(grace) => {}
            }
            // `hold` adds a use under the same lock, so none can come between the check and the end.
            let mut entries = self.lock();
            if *entry.holders.borrow() == 0 {
                remove(&mut entries, &scope, &entry);
                return;
            }
        }
        remove(&mut self.lock(), &scope, &entry);
    }
}

/// Removes `entry`, but not a newer one for the same scope.
fn remove<S: TopicState>(
    entries: &mut HashMap<TopicScope, Arc<Entry<S>>>,
    scope: &TopicScope,
    entry: &Arc<Entry<S>>,
) {
    if entries
        .get(scope)
        .is_some_and(|current| Arc::ptr_eq(current, entry))
    {
        entries.remove(scope);
    }
}

impl<S: TopicState> Hold<S> {
    /// Adds one use.
    fn new(entry: &Arc<Entry<S>>) -> Self {
        entry.holders.send_modify(|count| *count += 1);
        Self(Arc::clone(entry))
    }
}

impl<S: TopicState> Drop for Hold<S> {
    fn drop(&mut self) {
        self.0.holders.send_modify(|count| *count -= 1);
    }
}

// Each method forwards to the subscriber.
impl<S: TopicState> Updates for HeldSubscriber<S> {
    fn is_pending(&self) -> bool {
        self.subscriber.is_pending()
    }

    fn take(&mut self, id: &SubscriptionId, sequence: Sequence) -> Option<Ready> {
        self.subscriber.take(id, sequence)
    }

    fn snapshot_fits(&self, id: &SubscriptionId) -> bool {
        self.subscriber.snapshot_fits(id)
    }
}

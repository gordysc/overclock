//! Tests of subscriptions over a real socket.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use overclock_protocol::client::{ErrorCode, RequestError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Semaphore, mpsc};
use tokio_util::sync::CancellationToken;

use super::super::access::Caller;
use super::super::requests::{RequestContext, error};
use super::super::topics::{Feed, Publisher, Topic, TopicScope, TopicState, not_found};
use super::requests::{outcome, subscribe_to, with_id};
use super::*;

/// A state where each change replaces the number.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Cells {
    /// The last value.
    value: u64,
    /// Makes the state as large as a test needs it.
    padding: String,
}

impl TopicState for Cells {
    type Changes = u64;

    fn apply(&mut self, value: &u64) {
        self.value = *value;
    }

    fn merge(pending: &mut u64, newer: u64) {
        *pending = newer;
    }
}

/// A state that counts lines. The changes are the lines, so they grow.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Lines(usize);

impl TopicState for Lines {
    type Changes = Vec<String>;

    fn apply(&mut self, lines: &Vec<String>) {
        self.0 += lines.len();
    }

    fn merge(pending: &mut Vec<String>, newer: Vec<String>) {
        pending.extend(newer);
    }
}

/// A topic that a test controls. The name of the workspace selects its answer.
pub(super) struct TestTopic<S: TopicState> {
    /// The state of each new feed.
    first: S,
    /// Gives the publisher of each new feed to the test.
    opened: mpsc::UnboundedSender<Publisher<S>>,
    /// The parts that the test also has.
    shared: Arc<Shared>,
}

/// What a [`TestTopic`] and its test share.
struct Shared {
    /// Each `open` takes one permit and waits without one.
    gate: Semaphore,
    /// The number of calls of `open` that did not end.
    working: AtomicUsize,
    /// The number of all calls of `open`.
    calls: AtomicUsize,
    /// The token of each request that called `open`.
    tokens: Mutex<Vec<CancellationToken>>,
}

/// The test side of a [`TestTopic`].
pub(super) struct Control<S: TopicState> {
    /// Gets the publisher of each new feed.
    opened: mpsc::UnboundedReceiver<Publisher<S>>,
    /// The parts that the topic also has.
    shared: Arc<Shared>,
}

/// Counts one call of `open` until it ends or is dropped.
struct Working(Arc<Shared>);

impl Drop for Working {
    fn drop(&mut self) {
        self.0.working.fetch_sub(1, Ordering::SeqCst);
    }
}

impl<S: TopicState + Sync> TestTopic<S> {
    /// Creates a topic with an open gate, and its control.
    pub(super) fn with_control(first: S) -> (Self, Control<S>) {
        let (sender, opened) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            gate: Semaphore::new(1000),
            working: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            tokens: Mutex::default(),
        });
        let topic = Self {
            first,
            opened: sender,
            shared: Arc::clone(&shared),
        };
        (topic, Control { opened, shared })
    }
}

impl<S: TopicState + Sync> Topic for TestTopic<S> {
    type State = S;

    /// An agent can see the workspace `shared` only.
    fn permits(&self, caller: &Caller, scope: &TopicScope) -> bool {
        *caller == Caller::Management || scope.workspace_id.as_str() == "shared"
    }

    async fn open(
        &self,
        scope: &TopicScope,
        context: &RequestContext,
    ) -> Result<Feed<S>, RequestError> {
        self.shared.calls.fetch_add(1, Ordering::SeqCst);
        self.shared.working.fetch_add(1, Ordering::SeqCst);
        let _working = Working(Arc::clone(&self.shared));
        let token = context.ended().clone();
        self.shared.tokens.lock().unwrap().push(token);
        match scope.workspace_id.as_str() {
            "absent" => return Err(error(ErrorCode::NotFound, "no workspace absent")),
            "broken" => return Err(error(ErrorCode::Internal, "broken")),
            "panic" => panic!("the test asked for it"),
            _ => {}
        }
        self.shared.gate.acquire().await.unwrap().forget();
        let (publisher, feed) = Feed::new(self.first.clone());
        self.opened.send(publisher).expect("the test must listen");
        Ok(feed)
    }
}

impl<S: TopicState + Sync> Control<S> {
    /// Starts an engine with the topic `any`.
    pub(super) async fn engine(&self, topic: TestTopic<S>) -> Running {
        let mut topics = Topics::default();
        topics.register(TopicName::new("any").unwrap(), topic);
        Running::with_topics(topics, effective_uid()).await
    }

    /// Makes each new `open` wait.
    pub(super) fn close_gate(&self) {
        self.shared.gate.forget_permits(usize::MAX >> 4);
    }

    /// Lets one `open` go on.
    pub(super) fn let_one_pass(&self) {
        self.shared.gate.add_permits(1);
    }

    /// Returns the number of calls of `open` that still run.
    pub(super) fn working(&self) -> usize {
        self.shared.working.load(Ordering::SeqCst)
    }

    /// Returns the number of all calls of `open`.
    fn calls(&self) -> usize {
        self.shared.calls.load(Ordering::SeqCst)
    }

    /// Tells whether the token of each request is cancelled.
    pub(super) fn all_requests_ended(&self) -> bool {
        let tokens = self.shared.tokens.lock().unwrap();
        tokens.iter().all(CancellationToken::is_cancelled)
    }

    /// Returns the publisher of the next feed that the engine opened.
    fn publisher(&mut self) -> Publisher<S> {
        self.opened.try_recv().expect("a new feed")
    }
}

/// Checks one update and returns its content.
#[track_caller]
fn update<'a>(message: &'a Value, subscription: &str, sequence: u64, kind: &str) -> &'a Value {
    assert_eq!(message["subscription_id"], subscription, "{message}");
    assert_eq!(message["sequence"], sequence, "{message}");
    assert_eq!(message["update"]["type"], kind, "{message}");
    match kind {
        "snapshot" => &message["update"]["state"],
        "delta" => &message["update"]["changes"],
        _ => &Value::Null,
    }
}

impl Client {
    /// Subscribes, reads the snapshot and returns the subscription ID.
    async fn subscribe(&mut self) -> String {
        self.send(&request(subscribe_to("w"))).await;
        let response = self.next().await;
        let id = response["result"]["subscription_id"].as_str();
        let id = id.unwrap_or_else(|| panic!("{response}")).to_owned();
        update(&self.next().await, &id, 1, "snapshot");
        id
    }

    /// Stops a subscription.
    async fn unsubscribe(&mut self, id: &str) {
        let subscription_id = SubscriptionId::new(id).unwrap();
        let unsubscribe = request(Operation::Unsubscribe(Unsubscribe { subscription_id }));
        assert_eq!(self.ask(&unsubscribe).await, "ok");
    }
}

#[tokio::test(start_paused = true)]
async fn a_subscription_is_a_response_a_snapshot_and_then_changes() {
    let (topic, mut control) = TestTopic::with_control(Cells::default());
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;
    let first = client.subscribe().await;
    let publisher = control.publisher();

    // The feed already has changes, so the snapshot of the next one is ready at once.
    publisher.publish(7);
    client.send(&request(subscribe_to("w"))).await;
    let response = client.next().await;
    assert_eq!(response["result"]["subscription_id"], "s-2", "{response}");
    let snapshot = client.next().await;
    assert_eq!(update(&snapshot, "s-2", 1, "snapshot")["value"], 7);
    // The first one waits for its next quarter of a second.
    assert_eq!(update(&client.next().await, &first, 2, "delta"), 7);

    client.unsubscribe(&first).await;
    publisher.publish(8);
    publisher.publish(9);
    assert_eq!(update(&client.next().await, "s-2", 2, "delta"), 9);
    client.expect_silence().await;
}

#[tokio::test(start_paused = true)]
async fn a_client_gets_at_most_four_updates_in_a_second() {
    let (topic, mut control) = TestTopic::with_control(Cells::default());
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;
    client.subscribe().await;
    let publisher = control.publisher();

    let publish = async {
        for value in 1..=1000 {
            publisher.publish(value);
            sleep(Duration::from_millis(10)).await;
        }
    };
    let receive = async {
        let mut times = Vec::new();
        let mut last = 0;
        while last < 1000 {
            let message = client.next().await;
            last = message["update"]["changes"].as_u64().expect("a delta");
            times.push(Instant::now());
        }
        times
    };
    let ((), times) = tokio::join!(publish, receive);

    let second = Duration::from_secs(1);
    for (index, first) in times.iter().enumerate() {
        let in_second = times[index..]
            .iter()
            .take_while(|time| **time - *first < second);
        assert!(in_second.count() <= 4, "{times:?}");
    }
    assert!(
        times.len() >= 38,
        "the limit must not slow down more: {}",
        times.len()
    );
}

#[tokio::test(start_paused = true)]
async fn a_client_that_does_not_read_gets_a_gap_and_delays_nobody() {
    let (topic, mut control) = TestTopic::with_control(Lines::default());
    let engine = control.engine(topic).await;
    let mut slow = engine.authenticate().await;
    let old = slow.subscribe().await;
    let mut bystander = engine.authenticate().await;
    let id = bystander.subscribe().await;
    let publisher = control.publisher();

    // 100 lines of 1 kB in each step. The buffer of the socket is full after a few steps.
    for step in 0..100 {
        sleep(Duration::from_millis(250)).await;
        publisher.publish(vec!["a".repeat(1000); 100]);
        let start = Instant::now();
        let message = bystander.next().await;
        let lines = update(&message, &id, step + 2, "delta");
        assert_eq!(lines.as_array().unwrap().len(), 100, "step {step}");
        assert!(start.elapsed() < Duration::from_millis(10), "step {step}");
    }

    // The slow client reads again. It gets what was on its way, then the gap, then nothing.
    let mut sequence = 2;
    loop {
        let message = slow.next().await;
        if message["update"]["type"] == "gap" {
            update(&message, &old, sequence, "gap");
            break;
        }
        update(&message, &old, sequence, "delta");
        sequence += 1;
    }
    publisher.publish(vec!["late".to_owned()]);
    slow.expect_silence().await;

    slow.send(&request(subscribe_to("w"))).await;
    let response = slow.next().await;
    let new = response["result"]["subscription_id"].as_str().unwrap();
    assert_ne!(new, old);
    let snapshot = slow.next().await;
    assert_eq!(*update(&snapshot, new, 1, "snapshot"), 10_001);
}

#[tokio::test(start_paused = true)]
async fn a_watch_survives_fifteen_seconds_without_a_client() {
    let (topic, mut control) = TestTopic::with_control(Cells::default());
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;
    let id = client.subscribe().await;
    let publisher = control.publisher();

    // A client comes back at the last moment, after an unsubscribe and after a disconnect.
    client.unsubscribe(&id).await;
    sleep(Duration::from_millis(14_900)).await;
    client.subscribe().await;
    drop(client);
    sleep(Duration::from_millis(14_900)).await;
    let mut client = engine.authenticate().await;
    let id = client.subscribe().await;
    assert_eq!(control.calls(), 1, "the same producer");

    // A second client holds the watch alone.
    let mut second = engine.authenticate().await;
    let second_id = second.subscribe().await;
    client.unsubscribe(&id).await;
    sleep(Duration::from_secs(100)).await;
    assert!(!is_closed(&publisher));

    // A short visit starts the 15 seconds again.
    second.unsubscribe(&second_id).await;
    sleep(Duration::from_secs(10)).await;
    let id = client.subscribe().await;
    client.unsubscribe(&id).await;
    let start = Instant::now();
    publisher.closed().await;
    assert_eq!(start.elapsed().as_millis() / 10, 1500);

    client.subscribe().await;
    assert_eq!(control.calls(), 2, "a new producer");
    let _new = control.publisher();
}

#[tokio::test(start_paused = true)]
async fn the_65th_feed_without_a_subscriber_closes_at_once() {
    let (topic, mut control) = TestTopic::with_control(Cells::default());
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;

    // The second round shows that the feeds of the first one gave their places back.
    for round in 1..=2 {
        let mut publishers = Vec::new();
        for number in 0..65 {
            let scope = format!("w-{number}");
            client.send(&request(subscribe_to(&scope))).await;
            let response = client.next().await;
            let id = response["result"]["subscription_id"].as_str();
            let id = id.unwrap_or_else(|| panic!("{response}"));
            update(&client.next().await, id, 1, "snapshot");
            client.unsubscribe(id).await;
            publishers.push(control.publisher());
        }

        let closed = || publishers.iter().filter(|one| is_closed(one)).count();
        sleep(Duration::from_secs(1)).await;
        assert_eq!(closed(), 1, "round {round}");
        sleep(Duration::from_secs(15)).await;
        assert_eq!(closed(), 65, "round {round}");
    }
}

/// Tells whether the engine closed the feed of a publisher.
fn is_closed(publisher: &Publisher<Cells>) -> bool {
    use std::task::{Context, Poll, Waker};

    // One poll shows the state without a wait.
    let mut closed = std::pin::pin!(publisher.closed());
    let mut context = Context::from_waker(Waker::noop());
    matches!(closed.as_mut().poll(&mut context), Poll::Ready(()))
}

#[tokio::test(start_paused = true)]
async fn a_held_watch_keeps_the_engine_running() {
    let (topic, control) = TestTopic::with_control(Cells::default());
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;
    client.subscribe().await;
    let start = Instant::now();
    drop(client);

    // 15 seconds for the watch, and then the idle limit.
    assert_eq!(engine.idle_seconds_since(start).await, 135.0);
}

#[tokio::test(start_paused = true)]
async fn a_waiting_request_takes_over_from_an_abandoned_opener() {
    let (topic, control) = TestTopic::with_control(Cells::default());
    control.close_gate();
    let engine = control.engine(topic).await;
    let mut opener = engine.authenticate().await;
    let mut waiting = engine.authenticate().await;
    opener.send(&with_id("a", 1000, subscribe_to("w"))).await;
    sleep(Duration::from_millis(1)).await;
    waiting.send(&with_id("b", 60_000, subscribe_to("w"))).await;
    sleep(Duration::from_millis(1)).await;
    assert_eq!(
        control.calls(),
        1,
        "the second request must share the first open"
    );

    let expired = outcome(&opener.next().await);
    assert_eq!(expired.1, "deadline_exceeded");
    sleep(Duration::from_millis(1)).await;
    assert_eq!((control.calls(), control.working()), (2, 1));

    control.let_one_pass();
    assert_eq!(outcome(&waiting.next().await).1, "ok");
    update(&waiting.next().await, "s-1", 1, "snapshot");
}

#[tokio::test(start_paused = true)]
async fn a_failed_open_leaves_nothing_behind() {
    let (topic, control) = TestTopic::with_control(Cells::default());
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;
    for calls in 1..=3 {
        client.send(&request(subscribe_to("broken"))).await;
        assert_eq!(outcome(&client.next().await).1, "internal");
        assert_eq!(control.calls(), calls, "each request must try again");
    }
    let start = Instant::now();
    drop(client);
    assert_eq!(engine.idle_seconds_since(start).await, 120.0, "no watch");
}

#[tokio::test(start_paused = true)]
async fn the_end_of_the_producer_is_a_gap_and_the_next_client_opens_again() {
    let (topic, mut control) = TestTopic::with_control(Cells::default());
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;
    // One more than the limit of subscriptions, because a gap also frees the place.
    for calls in 1..=17 {
        let id = client.subscribe().await;
        assert_eq!(control.calls(), calls);
        let publisher = control.publisher();
        let clone = publisher.clone();
        drop(publisher);
        client.expect_silence().await;
        drop(clone);
        update(&client.next().await, &id, 2, "gap");
    }

    // The gap waits for its quarter of a second, so the old feed still has a subscriber here.
    let mut other = engine.authenticate().await;
    let id = client.subscribe().await;
    drop(control.publisher());
    other.subscribe().await;
    update(&client.next().await, &id, 2, "gap");
}

#[tokio::test(start_paused = true)]
async fn a_response_comes_before_updates_that_wait() {
    let (topic, mut control) = TestTopic::with_control(Lines::default());
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;
    client.subscribe().await;
    client.subscribe().await;
    let publisher = control.publisher();
    // The client does not read, so the engine waits in a write and both subscriptions fall behind.
    for _ in 0..20 {
        sleep(Duration::from_millis(250)).await;
        publisher.publish(vec!["a".repeat(1000); 100]);
    }
    client.send(&cancel()).await;
    sleep(Duration::from_secs(1)).await;

    while client.next().await.get("request_id").is_none() {}
    for _ in 0..2 {
        assert_eq!(client.next().await["update"]["type"], "gap");
    }
}

#[tokio::test(start_paused = true)]
async fn a_client_cannot_find_out_what_exists() {
    let (topic, control) = TestTopic::with_control(Cells::default());
    let engine = control.engine(topic).await;
    let mut agent = engine.connect().await;
    agent.ask(&hello(1)).await;
    let credential = authenticate(repeated("a"), Some("grant_a"));
    assert_eq!(agent.ask(&credential).await, "ok");
    let mut user = engine.authenticate().await;

    // The agent has no access to `w`, which exists.
    agent.send(&request(subscribe_to("w"))).await;
    let forbidden = agent.receive().await.unwrap();
    assert_eq!(control.calls(), 0, "the check comes before `open`");
    user.send(&request(subscribe_to("absent"))).await;
    let absent = user.receive().await.unwrap();
    assert_eq!(control.calls(), 1);
    let Operation::Subscribe(mut unknown) = subscribe_to("w") else {
        unreachable!("the function returns a subscribe");
    };
    unknown.topic = TopicName::new("unknown").unwrap();
    agent.send(&request(Operation::Subscribe(unknown))).await;
    let unknown = agent.receive().await.unwrap();

    assert_eq!(forbidden, absent);
    assert_eq!(forbidden, unknown);
    assert!(
        String::from_utf8(absent)
            .unwrap()
            .contains(&not_found().message)
    );

    agent.send(&request(subscribe_to("shared"))).await;
    assert_eq!(outcome(&agent.next().await).1, "ok");
}

#[tokio::test(start_paused = true)]
async fn the_17th_subscription_and_a_large_state_are_refused() {
    let (topic, control) = TestTopic::with_control(Cells::default());
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;
    for _ in 0..15 {
        client.subscribe().await;
    }
    let last = client.subscribe().await;
    client.send(&request(subscribe_to("w"))).await;
    assert_eq!(outcome(&client.next().await).1, "overloaded");
    client.unsubscribe(&last).await;
    client.subscribe().await;

    let padding = "a".repeat(MAX_PAYLOAD_BYTES);
    let (topic, control) = TestTopic::with_control(Cells { value: 0, padding });
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;
    client.send(&request(subscribe_to("w"))).await;
    assert_eq!(outcome(&client.next().await).1, "internal");
    client.expect_silence().await;
}

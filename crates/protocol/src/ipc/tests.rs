//! Tests of the client against an engine that the test plays itself, over a real socket.
//!
//! Tokio pauses the clock. It moves the clock forward only when every task waits.

use serde_json::{Value, json};
use tokio::time::Instant;

use super::*;
use crate::client::{ErrorCode, SubscribeResult, Update};
use crate::ids::{TopicName, WorkspaceId};

/// The timeout of each request.
const TIMEOUT: TimeoutMillis = TimeoutMillis::MIN;

/// The engine end of a connection.
pub(super) struct Peer(pub(super) UnixStream);

impl Peer {
    /// Receives one request, or `None` when the client closed the connection.
    pub(super) async fn receive(&mut self) -> Option<RequestEnvelope> {
        let payload = read_frame(&mut self.0).await.expect("a complete frame")?;
        Some(decode(&payload).expect("a valid request"))
    }

    /// Receives one request.
    pub(super) async fn request(&mut self) -> RequestEnvelope {
        self.receive().await.expect("a request")
    }

    /// Sends the outcome of a request.
    pub(super) async fn answer(&mut self, request: &RequestEnvelope, outcome: Outcome) {
        let request_id = request.request_id.clone();
        let response = ResponseEnvelope {
            request_id,
            outcome,
        };
        self.send(&encode(&response).unwrap()).await;
    }

    /// Sends the number of one update, with the type and the field of its content.
    async fn update(&mut self, id: &str, sequence: u64, update: Value) {
        let envelope = json!({
            "schema": "client",
            "major": 1,
            "subscription_id": id,
            "sequence": sequence,
            "update": update,
        });
        self.send(envelope.to_string().as_bytes()).await;
    }

    /// Sends one payload.
    pub(super) async fn send(&mut self, payload: &[u8]) {
        write_frame(&mut self.0, payload).await.unwrap();
    }

    /// Receives a `subscribe` and starts the subscription with a snapshot.
    async fn start_subscription(&mut self, id: &str) {
        let request = self.request().await;
        assert!(matches!(request.operation, Operation::Subscribe(_)));
        self.answer(&request, started(id)).await;
        // Nothing separates the first update from the response.
        self.update(id, 1, json!({ "type": "snapshot", "state": 1 }))
            .await;
    }

    /// Sends the updates with these sequences. Each one has its sequence as the change.
    async fn deltas(&mut self, id: &str, sequences: impl IntoIterator<Item = u64>) {
        for sequence in sequences {
            let delta = json!({ "type": "delta", "changes": sequence });
            self.update(id, sequence, delta).await;
        }
    }
}

/// Returns a client and its engine.
fn connected() -> (Client, Peer) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let engine = EngineInstanceId::new("engine_1").unwrap();
    (Client::new(ours, engine), Peer(theirs))
}

/// Returns the success of a `subscribe`.
fn started(id: &str) -> Outcome {
    let subscription_id = SubscriptionId::new(id).unwrap();
    Outcome::Result(OperationResult::Subscribe(SubscribeResult {
        subscription_id,
    }))
}

/// Returns an `unsubscribe`. The tests also use it as an operation without a meaning.
fn unsubscribe(id: &str) -> Operation {
    let subscription_id = SubscriptionId::new(id).unwrap();
    Operation::Unsubscribe(Unsubscribe { subscription_id })
}

/// Returns a `cancel` of this request.
fn cancel(request: &RequestEnvelope) -> Operation {
    let request_id = request.request_id.clone();
    Operation::Cancel(Cancel { request_id })
}

/// Returns the operand of a `subscribe`.
fn topic() -> Subscribe {
    Subscribe {
        topic: TopicName::new("numbers").unwrap(),
        workspace_id: WorkspaceId::new("w").unwrap(),
        target_id: None,
    }
}

/// Sends a request in its own task.
fn spawn_request(client: &Client, id: &str) -> tokio::task::JoinHandle<Answer> {
    let client = client.clone();
    let operation = unsubscribe(id);
    tokio::spawn(async move { client.request(operation, TIMEOUT).await })
}

/// Sends a request and answers it. The engine must get no other message before it.
///
/// After the answer, the client also handled everything that the engine sent before.
async fn round_trip(client: &Client, peer: &mut Peer) {
    let operation = unsubscribe("round-trip");
    let answer = async {
        let request = peer.request().await;
        assert_eq!(request.operation, operation);
        let outcome = Outcome::Result(OperationResult::Unsubscribe);
        peer.answer(&request, outcome).await;
    };
    let request = client.request(operation.clone(), TIMEOUT);
    let (answer, ()) = tokio::join!(request, answer);
    assert_eq!(answer, Ok(OperationResult::Unsubscribe));
}

/// Starts a subscription of numbers.
async fn subscribe(client: &Client, peer: &mut Peer, id: &str) -> Subscription<u64, u64> {
    let subscribe = client.subscribe(topic(), TIMEOUT);
    let (subscription, ()) = tokio::join!(subscribe, peer.start_subscription(id));
    subscription.unwrap()
}

#[tokio::test(start_paused = true)]
async fn requests_wait_together_and_a_dropped_one_is_cancelled() {
    let (client, mut peer) = connected();
    let first = spawn_request(&client, "first");
    let first_request = peer.request().await;
    let second = spawn_request(&client, "second");
    let second_request = peer.request().await;
    let dropped = spawn_request(&client, "dropped");
    let dropped_request = peer.request().await;
    assert_eq!(first_request.operation, unsubscribe("first"));
    assert_eq!(first_request.timeout_ms, TIMEOUT);

    dropped.abort();
    assert_eq!(peer.request().await.operation, cancel(&dropped_request));

    // The answers come in a different order, and one of them too late.
    let done = || Outcome::Result(OperationResult::Unsubscribe);
    let error = RequestError {
        code: ErrorCode::NotFound,
        message: "absent".to_owned(),
        retry_after_ms: None,
    };
    peer.answer(&dropped_request, done()).await;
    peer.answer(&second_request, Outcome::Error(error.clone()))
        .await;
    peer.answer(&first_request, done()).await;

    assert_eq!(second.await.unwrap(), Err(ClientError::Refused(error)));
    assert_eq!(first.await.unwrap(), Ok(OperationResult::Unsubscribe));
    round_trip(&client, &mut peer).await;
}

#[tokio::test(start_paused = true)]
async fn a_request_without_an_answer_ends_and_is_cancelled() {
    let (client, mut peer) = connected();
    let start = Instant::now();

    let answer = client.request(unsubscribe("a"), TIMEOUT).await;

    assert_eq!(answer, Err(ClientError::NoAnswer));
    let limit = Duration::from(TIMEOUT) + ANSWER_MARGIN;
    assert!(start.elapsed() >= limit, "the engine has time to answer");
    assert!(start.elapsed() < limit * 2);
    let request = peer.request().await;
    assert_eq!(peer.request().await.operation, cancel(&request));
}

#[tokio::test(start_paused = true)]
async fn a_subscription_gives_each_update_until_the_gap() {
    let (client, mut peer) = connected();
    let mut subscription = subscribe(&client, &mut peer, "s-1").await;
    // An update of an unknown subscription has no effect.
    peer.deltas("s-9", [1]).await;
    peer.deltas("s-1", [2]).await;
    peer.update("s-1", 3, json!({ "type": "gap" })).await;

    let next = subscription.next().await;
    assert_eq!(next, Ok(Some(Update::Snapshot { state: 1 })));
    let next = subscription.next().await;
    assert_eq!(next, Ok(Some(Update::Delta { changes: 2 })));
    assert_eq!(subscription.next().await, Ok(Some(Update::Gap)));
    assert_eq!(subscription.next().await, Ok(None));
}

#[tokio::test(start_paused = true)]
async fn a_lost_or_invalid_update_ends_the_subscription() {
    let (client, mut peer) = connected();

    let mut lost = subscribe(&client, &mut peer, "s-1").await;
    peer.deltas("s-1", [3]).await;
    assert!(matches!(
        lost.next().await,
        Ok(Some(Update::Snapshot { .. }))
    ));
    assert_eq!(lost.next().await, Ok(Some(Update::Gap)));
    // The engine stops at once, also when the caller keeps the subscription.
    assert_eq!(peer.request().await.operation, unsubscribe("s-1"));
    assert_eq!(lost.next().await, Ok(None));
    // The next message is the `subscribe` below, so this sends nothing.
    drop(lost);

    let mut invalid = subscribe(&client, &mut peer, "s-2").await;
    let text = json!({ "type": "delta", "changes": "text" });
    peer.update("s-2", 2, text).await;
    assert!(matches!(
        invalid.next().await,
        Ok(Some(Update::Snapshot { .. }))
    ));
    let expected = ClientError::InvalidMessage("invalid_body");
    assert_eq!(invalid.next().await, Err(expected));
    assert_eq!(peer.request().await.operation, unsubscribe("s-2"));
    assert_eq!(invalid.next().await, Ok(None));
}

#[tokio::test(start_paused = true)]
async fn a_slow_reader_gets_a_gap_and_delays_nobody() {
    let (client, mut peer) = connected();
    let mut slow = subscribe(&client, &mut peer, "s-1").await;
    let mut other = subscribe(&client, &mut peer, "s-2").await;

    // The snapshot takes one place, so the last of these updates finds a full queue.
    let last = MAX_WAITING_UPDATES as u64 + 1;
    peer.deltas("s-1", 2..=last).await;
    assert_eq!(peer.request().await.operation, unsubscribe("s-1"));
    peer.deltas("s-1", [last + 1]).await;
    round_trip(&client, &mut peer).await;
    peer.deltas("s-2", [2]).await;
    assert!(matches!(
        other.next().await,
        Ok(Some(Update::Snapshot { .. }))
    ));
    let next = other.next().await;
    assert_eq!(next, Ok(Some(Update::Delta { changes: 2 })));

    assert!(matches!(
        slow.next().await,
        Ok(Some(Update::Snapshot { .. }))
    ));
    for changes in 2..last {
        let next = slow.next().await;
        assert_eq!(next, Ok(Some(Update::Delta { changes })));
    }
    assert_eq!(slow.next().await, Ok(Some(Update::Gap)));
    assert_eq!(slow.next().await, Ok(None));
    // The engine already stopped this one, so the drop sends nothing.
    drop(slow);
    round_trip(&client, &mut peer).await;
}

#[tokio::test(start_paused = true)]
async fn a_dropped_subscription_stops_at_the_engine() {
    let (client, mut peer) = connected();

    let subscription = subscribe(&client, &mut peer, "s-1").await;
    drop(subscription);
    assert_eq!(peer.request().await.operation, unsubscribe("s-1"));

    // The caller leaves before the answer, and the `cancel` comes too late.
    let mut early = Box::pin(client.subscribe::<u64, u64>(topic(), TimeoutMillis::MAX));
    let request = tokio::select! {
        _ = &mut early => panic!("the engine did not answer yet"),
        request = peer.request() => request,
    };
    drop(early);
    assert_eq!(peer.request().await.operation, cancel(&request));
    peer.answer(&request, started("s-2")).await;
    assert_eq!(peer.request().await.operation, unsubscribe("s-2"));

    // The caller leaves after the client got the answer, but before the caller saw it.
    let mut late = Box::pin(client.subscribe::<u64, u64>(topic(), TimeoutMillis::MAX));
    let request = tokio::select! {
        _ = &mut late => panic!("the engine did not answer yet"),
        request = peer.request() => request,
    };
    peer.answer(&request, started("s-3")).await;
    round_trip(&client, &mut peer).await;
    drop(late);
    assert_eq!(peer.request().await.operation, unsubscribe("s-3"));
}

#[tokio::test(start_paused = true)]
async fn the_end_of_the_engine_reaches_every_caller() {
    let (client, mut peer) = connected();
    let mut subscription = subscribe(&client, &mut peer, "s-1").await;
    let waiting = spawn_request(&client, "a");
    peer.request().await;

    drop(peer);

    assert_eq!(waiting.await.unwrap(), Err(ClientError::Closed));
    assert!(matches!(
        subscription.next().await,
        Ok(Some(Update::Snapshot { .. }))
    ));
    assert_eq!(subscription.next().await, Ok(Some(Update::Gap)));
    assert_eq!(subscription.next().await, Ok(None));
    let later = client.request(unsubscribe("b"), TIMEOUT).await;
    assert_eq!(later, Err(ClientError::Closed));
}

#[tokio::test(start_paused = true)]
async fn an_invalid_answer_fails_its_request_only() {
    let (client, mut peer) = connected();
    let waiting = spawn_request(&client, "a");
    let id = peer.request().await.request_id;
    let unknown = json!({
        "schema": "client",
        "major": 1,
        "request_id": id,
        "result": { "type": "later" },
    });
    peer.send(unknown.to_string().as_bytes()).await;
    let expected = ClientError::InvalidMessage("unknown_type");
    assert_eq!(waiting.await.unwrap(), Err(expected));
    round_trip(&client, &mut peer).await;

    // Nobody knows which request this one belongs to, so the client leaves.
    let waiting = spawn_request(&client, "b");
    peer.request().await;
    peer.send(b"not JSON").await;
    assert_eq!(waiting.await.unwrap(), Err(ClientError::Closed));
    assert_eq!(peer.receive().await, None);
}

#[tokio::test(start_paused = true)]
async fn the_connection_lives_as_long_as_its_last_user() {
    let (client, mut peer) = connected();
    let mut subscription = subscribe(&client, &mut peer, "s-1").await;
    drop(client.clone());
    round_trip(&client, &mut peer).await;

    drop(client);
    peer.deltas("s-1", [2]).await;
    assert!(matches!(
        subscription.next().await,
        Ok(Some(Update::Snapshot { .. }))
    ));
    let next = subscription.next().await;
    assert_eq!(next, Ok(Some(Update::Delta { changes: 2 })));

    drop(subscription);
    // The `unsubscribe` can still reach the engine before the end.
    while peer.receive().await.is_some() {}
}

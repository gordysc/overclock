//! Tests of the requests in flight, of jobs and of the stop of the engine.

use std::cell::Cell;
use std::collections::BTreeMap;

use overclock_protocol::client::RequestError;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::super::access::Caller;
use super::super::requests::RequestContext;
use super::super::topics::{Feed, Topic, TopicScope};
use super::topics::{Cells, TestTopic};
use super::*;

/// The longest timeout of a request.
const LONG: u64 = 600_000;

/// Accepts a job in `open` and then never answers.
struct JobTopic<F>(F);

// `F` is the job. It gets the token for the stop of the engine.
impl<F, W> Topic for JobTopic<F>
where
    F: Fn(CancellationToken) -> W + Send + Sync + 'static,
    W: Future<Output = ()> + Send + 'static,
{
    type State = Cells;

    fn permits(&self, _caller: &Caller, _scope: &TopicScope) -> bool {
        true
    }

    async fn open(
        &self,
        _scope: &TopicScope,
        context: &RequestContext,
    ) -> Result<Feed<Cells>, RequestError> {
        context.jobs().accept(&self.0)?;
        std::future::pending().await
    }
}

/// Starts an engine with the one topic `jobs`.
async fn engine_with_job<F, W>(job: F) -> Running
where
    F: Fn(CancellationToken) -> W + Send + Sync + 'static,
    W: Future<Output = ()> + Send + 'static,
{
    let mut topics = Topics::default();
    topics.register(TopicName::new("jobs").unwrap(), JobTopic(job));
    Running::with_topics(topics, effective_uid()).await
}

/// Encodes a `cancel`.
fn cancel_of(id: &str, target: &str) -> Vec<u8> {
    let request_id = RequestId::new(target).unwrap();
    with_id(id, LONG, Operation::Cancel(Cancel { request_id }))
}

/// Returns a `subscribe` to the topic `any`.
pub(super) fn subscribe_to(workspace: &str) -> Operation {
    Operation::Subscribe(Subscribe {
        topic: TopicName::new("any").unwrap(),
        workspace_id: WorkspaceId::new(workspace).unwrap(),
        target_id: None,
    })
}

/// Encodes a request with this ID and timeout.
pub(super) fn with_id(id: &str, timeout_ms: u64, operation: Operation) -> Vec<u8> {
    let envelope = RequestEnvelope {
        request_id: RequestId::new(id).unwrap(),
        timeout_ms: TimeoutMillis::new(timeout_ms).unwrap(),
        operation,
    };
    encode(&envelope).unwrap()
}

/// Returns the request ID of a response, and the error code or `ok`.
pub(super) fn outcome(response: &Value) -> (String, String) {
    let id = response["request_id"].as_str().expect("a response");
    let code = response["error"]["code"].as_str().unwrap_or("ok");
    (id.to_owned(), code.to_owned())
}

impl Client {
    /// Receives one message. A minute without one is a failure, so a test cannot wait forever.
    pub(super) async fn next(&mut self) -> Value {
        let payload = timeout(Duration::from_secs(60), self.receive()).await;
        let payload = payload.expect("a message in time").expect("a message");
        serde_json::from_slice(&payload).unwrap()
    }

    /// Receives `count` responses in any order.
    async fn outcomes(&mut self, count: usize) -> BTreeMap<String, String> {
        let mut outcomes = BTreeMap::new();
        for _ in 0..count {
            let (id, code) = outcome(&self.next().await);
            let previous = outcomes.insert(id.clone(), code);
            assert_eq!(previous, None, "two responses for {id}");
        }
        outcomes
    }

    /// Fails when a message comes in the next ten seconds.
    pub(super) async fn expect_silence(&mut self) {
        let message = timeout(Duration::from_secs(10), self.next()).await;
        assert!(message.is_err(), "{message:?}");
    }
}

/// Returns a map of IDs and codes.
fn codes<const N: usize>(codes: [(&str, &str); N]) -> BTreeMap<String, String> {
    let pairs = codes.map(|(id, code)| (id.to_owned(), code.to_owned()));
    BTreeMap::from(pairs)
}

#[tokio::test(start_paused = true)]
async fn a_request_ends_once_and_its_work_is_dropped() {
    let (topic, control) = TestTopic::with_control(Cells::default());
    control.close_gate();
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;

    // The time starts when the frame is complete. This one needs three seconds to arrive.
    let mut frame = Vec::new();
    let slow = with_id("slow", 2000, subscribe_to("w"));
    write_frame(&mut frame, &slow).await.unwrap();
    let (first, second) = frame.split_at(20);
    client.0.write_all(first).await.unwrap();
    sleep(Duration::from_secs(3)).await;
    client.0.write_all(second).await.unwrap();
    let start = Instant::now();
    let expected = codes([("slow", "deadline_exceeded")]);
    assert_eq!(client.outcomes(1).await, expected);
    assert_eq!(seconds_since(start), 2.0);
    assert_eq!(control.working(), 0);

    client.send(&with_id("a", LONG, subscribe_to("w"))).await;
    client.send(&cancel_of("c1", "a")).await;
    let expected = codes([("a", "cancelled"), ("c1", "ok")]);
    assert_eq!(client.outcomes(2).await, expected);
    assert_eq!(control.working(), 0);

    // A cancellation of an ended or unknown request changes nothing.
    client.send(&cancel_of("c2", "a")).await;
    client.send(&cancel_of("c3", "unknown")).await;
    let expected = codes([("c2", "ok"), ("c3", "ok")]);
    assert_eq!(client.outcomes(2).await, expected);
    client.expect_silence().await;

    // A client that leaves gets no response, and its work also ends.
    client.send(&with_id("b", LONG, subscribe_to("w"))).await;
    sleep(Duration::from_millis(1)).await;
    assert_eq!(control.working(), 1);
    drop(client);
    sleep(Duration::from_millis(1)).await;
    assert_eq!(control.working(), 0);
    assert!(control.all_requests_ended());
}

#[tokio::test(start_paused = true)]
async fn a_cancel_at_any_moment_gives_one_response() {
    let (topic, control) = TestTopic::with_control(Cells::default());
    control.close_gate();
    let engine = control.engine(topic).await;

    // The number of steps between the cancel and the end of the work moves the race.
    let mut results = BTreeMap::<String, usize>::new();
    for before in 0..8 {
        for after in 0..8 {
            let mut client = engine.authenticate().await;
            let workspace = format!("w-{before}-{after}");
            client
                .send(&with_id("a", LONG, subscribe_to(&workspace)))
                .await;
            yield_times(before).await;
            control.let_one_pass();
            yield_times(after).await;
            client.send(&cancel_of("c", "a")).await;

            let mut responses = Vec::new();
            while let Ok(message) = timeout(Duration::from_secs(1), client.next()).await {
                if message.get("request_id").is_some() {
                    responses.push(outcome(&message));
                }
            }
            responses.sort();
            assert_eq!(responses.len(), 2, "{workspace}: {responses:?}");
            assert_eq!(responses[1], ("c".to_owned(), "ok".to_owned()));
            *results.entry(responses[0].1.clone()).or_default() += 1;
            control.close_gate();
        }
    }
    // Both ends of the race occurred, so the test looked at it.
    assert!(
        results.contains_key("ok") && results.contains_key("cancelled"),
        "{results:?}"
    );
    assert_eq!(results.len(), 2, "{results:?}");
}

/// Lets the other tasks run `count` times.
async fn yield_times(count: usize) {
    for _ in 0..count {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_repeated_id_does_not_disturb_the_first_request() {
    let (topic, control) = TestTopic::with_control(Cells::default());
    control.close_gate();
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;
    let subscribe = with_id("a", LONG, subscribe_to("w"));
    client.send(&subscribe).await;

    // Each operation must refuse the ID. The `cancel` names its own ID, which is also the ID of the
    // first request, so an engine that runs it would stop that request.
    let unsubscribe = Operation::Unsubscribe(Unsubscribe {
        subscription_id: SubscriptionId::new("s-1").unwrap(),
    });
    for repeated in [
        subscribe,
        cancel_of("a", "a"),
        with_id("a", LONG, unsubscribe),
    ] {
        client.send(&repeated).await;
        assert_eq!(client.outcomes(1).await, codes([("a", "invalid_request")]));
        assert_eq!(control.working(), 1);
    }

    client.send(&cancel_of("c", "a")).await;
    let expected = codes([("a", "cancelled"), ("c", "ok")]);
    assert_eq!(client.outcomes(2).await, expected);
    // The ID is free after its response.
    client.send(&with_id("a", 1000, subscribe_to("w"))).await;
    let expected = codes([("a", "deadline_exceeded")]);
    assert_eq!(client.outcomes(1).await, expected);
}

#[tokio::test(start_paused = true)]
async fn a_request_that_panics_is_an_internal_error() {
    let (topic, control) = TestTopic::with_control(Cells::default());
    let engine = control.engine(topic).await;
    let mut client = engine.authenticate().await;

    client
        .send(&with_id("a", LONG, subscribe_to("panic")))
        .await;

    assert_eq!(client.outcomes(1).await, codes([("a", "internal")]));
    assert_eq!(client.ask(&cancel()).await, "ok");
}

#[tokio::test(start_paused = true)]
async fn an_accepted_job_survives_its_request() {
    let (finished, mut jobs) = mpsc::unbounded_channel();
    let engine = engine_with_job(move |_stop| {
        let finished = finished.clone();
        async move {
            // Longer than the idle limit, so the job must also keep the engine running.
            sleep(Duration::from_secs(300)).await;
            let _ = finished.send(());
        }
    })
    .await;
    let subscribe = |id, limit, workspace| {
        let topic = TopicName::new("jobs").unwrap();
        let workspace_id = WorkspaceId::new(workspace).unwrap();
        let target_id = None;
        let subscribe = Subscribe {
            topic,
            workspace_id,
            target_id,
        };
        with_id(id, limit, Operation::Subscribe(subscribe))
    };

    let start = Instant::now();
    let mut client = engine.authenticate().await;
    client.send(&subscribe("a", LONG, "w1")).await;
    // The request must reach the job first. A cancel before that leaves no job.
    sleep(Duration::from_millis(1)).await;
    client.send(&cancel_of("c", "a")).await;
    client.outcomes(2).await;
    client.send(&subscribe("b", 1, "w2")).await;
    let expected = codes([("b", "deadline_exceeded")]);
    assert_eq!(client.outcomes(1).await, expected);
    client.send(&subscribe("d", LONG, "w3")).await;
    sleep(Duration::from_millis(1)).await;
    drop(client);

    assert_eq!(engine.idle_seconds_since(start).await, 420.0);
    for _ in 0..3 {
        jobs.try_recv().expect("the job must finish");
    }
}

#[tokio::test(start_paused = true)]
async fn a_client_that_floods_and_reads_late_gets_one_response_for_each_request() {
    const COUNT: usize = 5000;
    let engine = Running::new(effective_uid()).await;
    let client = engine.authenticate().await;
    let (mut reader, mut writer) = client.0.into_split();
    let sent = Cell::new(0);

    let flood = async {
        for number in 0..COUNT {
            let payload = with_id(&format!("r{number}"), LONG, subscribe_to("w"));
            write_frame(&mut writer, &payload).await.unwrap();
            sent.set(number + 1);
            // The engine can finish this request before it gets the next one.
            sleep(Duration::from_millis(1)).await;
        }
    };
    let read_late = async {
        // The engine finishes each request at once. Only responses that wait for this client can
        // stop it.
        sleep(Duration::from_secs(10)).await;
        assert!(sent.get() < COUNT, "the engine must stop reading");
        let mut seen = BTreeMap::new();
        for _ in 0..COUNT {
            let payload = read_frame(&mut reader).await.unwrap().unwrap();
            let response: Value = serde_json::from_slice(&payload).unwrap();
            let (id, code) = outcome(&response);
            assert!(seen.insert(id, code).is_none(), "{response}");
        }
    };
    tokio::join!(flood, read_late);
}

#[tokio::test(start_paused = true)]
async fn a_job_keeps_the_engine_running_without_a_client() {
    let engine = Running::new(effective_uid()).await;
    let client = engine.authenticate().await;
    let start = Instant::now();
    let job = |_stop| sleep(Duration::from_secs(300));
    engine.jobs.accept(job).unwrap();
    drop(client);
    assert_eq!(engine.idle_seconds_since(start).await, 420.0);
}

#[tokio::test(start_paused = true)]
async fn a_stop_gives_jobs_five_seconds_and_does_not_wait_for_clients() {
    let second = Duration::from_secs(1);
    // The job ends three seconds after the token, or it ignores the token.
    for (ignores, seconds) in [(false, 3.0), (true, 5.0)] {
        let engine = Running::new(effective_uid()).await;
        let (saved, mut saves) = oneshot::channel();
        let job = |stop: CancellationToken| async move {
            if ignores {
                std::future::pending::<()>().await;
            }
            stop.cancelled().await;
            sleep(second * 3).await;
            let _ = saved.send(());
        };
        engine.jobs.accept(job).unwrap();
        let mut quiet = engine.authenticate().await;
        // This one sends until the engine waits for it, and it never reads.
        let mut stuck = engine.authenticate().await;
        while timeout(second, stuck.send(&cancel())).await.is_ok() {}

        let start = Instant::now();
        drop(engine.stop);
        // A new engine already waits. It must get the locks before its own limit ends.
        let next = start_engine(&engine.directories).await;
        next.expect("the old engine must finish in time");
        assert_eq!(seconds_since(start), seconds);
        assert_eq!(engine.task.await.unwrap(), StopReason::Requested);
        assert_eq!(quiet.receive().await, None);
        assert_eq!(saves.try_recv().is_ok(), !ignores);
    }
}

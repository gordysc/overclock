//! Tests of the requests in flight, of jobs and of the stop of the engine.

use std::cell::Cell;
use std::collections::BTreeMap;

use serde_json::Value;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::*;

/// The longest timeout of a request.
const LONG: u64 = 600_000;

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

//! Runs a connection against workers in memory.
//!
//! The tests pause the clock. It then jumps to the next deadline when every task waits, so a test
//! that would hang fails at once.

use std::time::Duration;

use overclock_protocol::units::TargetGeneration;
use overclock_protocol::worker::{Command, Enumerate, Event, EventEnvelope, Fault, FaultCode};
use tokio::io::AsyncWriteExt;
use tokio::time::Instant;

use super::connection::{Connection, GRACE, HELLO_TIMEOUT_MS, WorkerError};
use super::peer::{bytes, enumerated, envelope, fault, frame, hello, in_memory_worker};
use super::worker::Worker;

/// The timeout of the command after the hello.
const TIMEOUT_MS: u64 = 5_000;

/// Opens a connection and sends one command.
async fn enumerate(worker: Worker) -> Result<Event, WorkerError> {
    let connection = Connection::open(worker).await?;
    let command = Command::Enumerate(Enumerate { pid: None });
    let (connection, event) = connection.request(command, TIMEOUT_MS).await?;
    connection.close().await;
    Ok(event)
}

/// Changes a correct answer into the bytes that a broken worker sends.
type Breakage = fn(EventEnvelope) -> Vec<u8>;

/// Each broken answer gives a typed error and ends the worker.
#[tokio::test(start_paused = true)]
async fn a_broken_answer_ends_the_worker() {
    let cases: [(Breakage, &str); 10] = [
        (|_| vec![], "Ended"),
        (|answer| bytes(&answer)[..9].to_vec(), "Frame(Truncated)"),
        (|_| frame(b""), "Frame(Empty)"),
        (
            |_| 1_048_577_u32.to_le_bytes().to_vec(),
            "Frame(TooLarge(1048577))",
        ),
        (|_| frame(b"garbage"), r#"Protocol("malformed_json")"#),
        (
            |answer| {
                let text = String::from_utf8(bytes(&answer)).expect("UTF-8");
                text.replace(r#""major":1"#, r#""major":2"#).into_bytes()
            },
            "Incompatible",
        ),
        (
            |answer| {
                let sequence = 3.try_into().expect("in range");
                bytes(&EventEnvelope { sequence, ..answer })
            },
            r#"Protocol("an event is missing")"#,
        ),
        (
            |answer| {
                let request_id = None;
                bytes(&EventEnvelope {
                    request_id,
                    ..answer
                })
            },
            r#"Protocol("the event answers another request")"#,
        ),
        (
            |answer| {
                let request_id = envelope(1, hello(1)).request_id;
                bytes(&EventEnvelope {
                    request_id,
                    ..answer
                })
            },
            r#"Protocol("the event answers another request")"#,
        ),
        (
            |_| {
                let fault = Event::Fault(Fault {
                    code: FaultCode::TargetExited,
                    message: String::new(),
                    generation: Some(TargetGeneration::MAX),
                });
                bytes(&envelope(2, fault))
            },
            r#"Protocol("the event has another generation")"#,
        ),
    ];
    for (breakage, expected) in cases {
        let (worker, mut peer) = in_memory_worker();
        let (result, ()) = tokio::join!(enumerate(worker), async {
            peer.greet().await;
            let raw = breakage(envelope(2, enumerated(vec![])));
            peer.output.write_all(&raw).await.expect("an open stream");
            peer.output.shutdown().await.expect("an open stream");
            peer.dropped().await;
        });
        let error = result.expect_err(expected);
        assert_eq!(format!("{error:?}"), expected);
    }
}

/// The engine refuses a worker with another version or without a hello.
#[tokio::test(start_paused = true)]
async fn the_first_answer_is_a_compatible_hello() {
    let other = r#"Protocol("the event does not answer hello")"#;
    let cases = [
        (hello(2), "Incompatible"),
        (fault(FaultCode::IncompatibleProtocol), "Incompatible"),
        (fault(FaultCode::Internal), other),
        (enumerated(vec![]), other),
    ];
    for (event, expected) in cases {
        let (worker, mut peer) = in_memory_worker();
        let (result, ()) = tokio::join!(Connection::open(worker), async {
            peer.receive().await;
            peer.answer(event).await;
            peer.dropped().await;
        });
        let error = result.err().expect(expected);
        assert_eq!(format!("{error:?}"), expected);
    }
}

/// An event that comes again does not answer the next command.
#[tokio::test(start_paused = true)]
async fn a_repeated_event_is_ignored() {
    let (worker, mut peer) = in_memory_worker();
    let (result, ()) = tokio::join!(enumerate(worker), async {
        peer.greet().await;
        let repeated = bytes(&envelope(1, hello(1)));
        let write = peer.output.write_all(&repeated).await;
        write.expect("an open stream");
        peer.answer(enumerated(vec![])).await;
    });
    assert_eq!(result.expect("an answer"), enumerated(vec![]));
}

/// A worker that never answers costs the timeout of its command and the grace period.
#[tokio::test(start_paused = true)]
async fn a_silent_worker_meets_a_deadline() {
    for (answers_hello, timeout_ms) in [(false, HELLO_TIMEOUT_MS), (true, TIMEOUT_MS)] {
        let (worker, mut peer) = in_memory_worker();
        let start = Instant::now();
        let (result, ()) = tokio::join!(enumerate(worker), async {
            let command = if answers_hello {
                peer.greet().await
            } else {
                peer.receive().await
            };
            assert_eq!(command.timeout_ms.get(), timeout_ms);
            peer.dropped().await;
        });
        assert!(matches!(result, Err(WorkerError::TimedOut)), "{result:?}");
        assert_eq!(start.elapsed(), Duration::from_millis(timeout_ms) + GRACE);
    }
}

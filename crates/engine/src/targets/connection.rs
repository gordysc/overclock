//! The framed connection to one worker, with one request at a time.

use std::collections::BTreeSet;
use std::io::{self, ErrorKind};
use std::time::Duration;

use overclock_protocol::frame::{FrameError, read_frame, write_frame};
use overclock_protocol::ids::RequestId;
use overclock_protocol::message::{DecodeError, DecodeFailure, decode, encode};
use overclock_protocol::sequence::{Observation, Sequence, SequenceTracker};
use overclock_protocol::units::TimeoutMillis;
use overclock_protocol::version::Capabilities;
use overclock_protocol::worker::{
    Command, CommandEnvelope, Event, EventEnvelope, FaultCode, VERSION,
};
use tokio::time::timeout;

use super::worker::Worker;

/// The time to answer the first command. It includes the start of the .NET runtime.
pub(super) const HELLO_TIMEOUT_MS: u64 = 10_000;
/// The extra time before the engine gives up. A worker that keeps its own deadline can then still
/// report `timed_out` itself.
pub(super) const GRACE: Duration = Duration::from_secs(2);

/// The reason that a worker did not give a usable answer. The engine then killed the worker.
///
/// No variant holds text from the worker, because a broken message can contain data of the target.
#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    /// The operating system could not start the worker.
    #[error("the worker did not start")]
    Launch(#[source] io::Error),
    /// The worker did not answer before the deadline.
    #[error("the worker did not answer in time")]
    TimedOut,
    /// The worker ended or closed its output before it answered.
    #[error("the worker ended before it answered")]
    Ended,
    /// The byte stream from or to the worker is not usable.
    #[error("the stream of the worker failed")]
    Frame(#[source] FrameError),
    /// The worker has another schema or major version.
    #[error("the worker has an incompatible version")]
    Incompatible,
    /// The worker broke a rule of the contract. The text names the rule.
    #[error("the worker broke the protocol: {0}")]
    Protocol(&'static str),
}

impl From<FrameError> for WorkerError {
    fn from(error: FrameError) -> Self {
        match error {
            // A worker that ended closes both pipes. The write and the read race to see it first.
            FrameError::Io(error) if error.kind() == ErrorKind::BrokenPipe => Self::Ended,
            error => Self::Frame(error),
        }
    }
}

impl From<DecodeError> for WorkerError {
    fn from(error: DecodeError) -> Self {
        match error.reason {
            DecodeFailure::WrongSchema(_) | DecodeFailure::UnsupportedMajor(_) => {
                Self::Incompatible
            }
            // The category is a fixed word. The text of the error can repeat the payload.
            reason => Self::Protocol(reason.category()),
        }
    }
}

/// An open connection to a worker.
///
/// [`request`](Self::request) takes the connection and gives it back only with a valid answer. A
/// failed or cancelled request therefore always ends the worker, and no code can use a stream that
/// stopped inside a frame.
pub(super) struct Connection {
    /// The worker.
    worker: Worker,
    /// The sequence of the next command.
    next: Sequence,
    /// Checks the order of the events.
    events: SequenceTracker,
}

impl Connection {
    /// Sends the hello command and checks that both sides have the same major version.
    ///
    /// # Errors
    ///
    /// Returns an error when the worker does not answer correctly. The worker is then dead.
    pub(super) async fn open(worker: Worker) -> Result<Self, WorkerError> {
        let connection = Self {
            worker,
            next: Sequence::MIN,
            events: SequenceTracker::new(),
        };
        let ours = Capabilities {
            version: VERSION,
            // The engine does not know an optional feature yet.
            features: BTreeSet::new(),
        };
        let hello = Command::Hello(ours.clone());
        let (connection, event) = connection.request(hello, HELLO_TIMEOUT_MS).await?;
        let error = match event {
            Event::Hello(theirs) if ours.negotiate(&theirs).is_ok() => return Ok(connection),
            Event::Hello(_) => WorkerError::Incompatible,
            Event::Fault(fault) if fault.code == FaultCode::IncompatibleProtocol => {
                WorkerError::Incompatible
            }
            _ => WorkerError::Protocol("the event does not answer hello"),
        };
        connection.close().await;
        Err(error)
    }

    /// Sends a command and returns the event that answers it. A fault is also an answer.
    ///
    /// # Errors
    ///
    /// Returns an error when there is no valid answer before the deadline. The worker is then dead.
    pub(super) async fn request(
        mut self,
        command: Command,
        timeout_ms: u64,
    ) -> Result<(Self, Event), WorkerError> {
        let limit = TimeoutMillis::new(timeout_ms).expect("a constant from 1 ms to ten minutes");
        let answer = timeout(Duration::from(limit) + GRACE, self.exchange(command, limit))
            .await
            // The outer result is the timeout and the inner one is the exchange.
            .unwrap_or(Err(WorkerError::TimedOut));
        match answer {
            Ok(event) => Ok((self, event)),
            Err(error) => {
                self.close().await;
                Err(error)
            }
        }
    }

    /// Writes one command and reads its answer.
    async fn exchange(
        &mut self,
        command: Command,
        timeout_ms: TimeoutMillis,
    ) -> Result<Event, WorkerError> {
        let sequence = self.next;
        self.next = sequence.next().expect("fewer than 2^53 commands");
        // The sequence makes the ID unique on this connection.
        let request_id = RequestId::new(format!("req-{}", sequence.get()))
            .expect("the prefix and the digits are valid in an ID");
        let envelope = CommandEnvelope {
            request_id,
            sequence,
            timeout_ms,
            command,
        };
        let payload = encode(&envelope).expect("a command always has a JSON form");
        write_frame(&mut self.worker.input, &payload).await?;

        loop {
            let payload = read_frame(&mut self.worker.output)
                .await?
                .ok_or(WorkerError::Ended)?;
            let answer: EventEnvelope = decode(&payload)?;
            // No session runs yet, so the worker has no reason to drop an event.
            match self.events.observe(answer.sequence, None) {
                Observation::Contiguous => {}
                // The contract ignores a repeated event. The deadline bounds the loop.
                Observation::Stale => continue,
                _ => return Err(WorkerError::Protocol("an event is missing")),
            }
            if answer.request_id.as_ref() != Some(&envelope.request_id) {
                return Err(WorkerError::Protocol("the event answers another request"));
            }
            let generation = answer.event.generation();
            // A fault can come without a generation.
            if generation.is_some() && generation != envelope.command.generation() {
                return Err(WorkerError::Protocol("the event has another generation"));
            }
            return Ok(answer.event);
        }
    }

    /// Ends the worker. It never touches the target.
    pub(super) async fn close(self) {
        self.worker.kill().await;
    }
}

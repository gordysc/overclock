//! An authenticated connection: a reader that starts requests, and one writer.
//!
//! To add an operation:
//!
//! 1. Add it to the schema, as `crates/protocol/src/client.rs` describes.
//! 2. Decide who can use it, in `Caller::permits` in `access.rs`.
//! 3. Add an arm in `Session::handle` here. Call `Session::start` with a future that gives
//!    the result. The engine drops the future on a cancellation, at the deadline and when the client
//!    leaves. Work that must survive this goes to [`RequestContext::jobs`].
//!
//! The two `match` expressions do not compile until steps 2 and 3 are done.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use overclock_protocol::client::{
    ErrorCode, Operation, OperationResult, Outcome, RequestEnvelope, RequestError, ResponseEnvelope,
};
use overclock_protocol::frame::{FrameError, MAX_PAYLOAD_BYTES, read_frame, write_frame};
use overclock_protocol::ids::RequestId;
use overclock_protocol::message::{decode, encode};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout};

use super::access::Caller;
use super::connection::{
    Close, Context, HANDSHAKE_LIMIT, is_handshake, out_of_order, refuse_payload,
};
use super::requests::{InFlight, MAX_REQUESTS, RequestContext, RequestTable, error, finish};

/// A response, and what the writer does with it.
struct Command {
    /// The response.
    response: ResponseEnvelope,
    /// The other effect.
    action: Action,
    /// Frees the place of the request after the write.
    _in_flight: Option<InFlight>,
}

/// What the writer does besides the write of a response.
enum Action {
    /// Nothing.
    None,
    /// Ends the connection after the response.
    Close,
}

/// The reading side of a connection.
struct Session {
    /// What all connections share.
    context: Arc<Context>,
    /// The client.
    caller: Caller,
    /// The requests in flight.
    table: RequestTable,
    /// The tasks of the requests. They end when the set is dropped.
    tasks: JoinSet<()>,
    /// Takes the responses to the writer. A full queue stops the reader, so a client that does not
    /// read also cannot send more work.
    commands: mpsc::Sender<Command>,
}

/// Serves an authenticated client until it leaves or breaks a rule.
pub(super) async fn run(
    mut reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    caller: Caller,
    context: Arc<Context>,
) {
    let (commands, queue) = mpsc::channel(MAX_REQUESTS);
    let mut session = Session {
        context,
        caller,
        table: RequestTable::default(),
        tasks: JoinSet::new(),
        commands: commands.clone(),
    };
    let mut writing = pin!(write(writer, queue));
    // Both futures stay at their place until one ends, so no half of a frame is lost.
    let close = tokio::select! {
        close = session.read(&mut reader) => close,
        _ = &mut writing => return,
    };
    // This drops the requests in flight.
    drop(session);
    if let Close::After(response) = close {
        let last = async {
            let _ = commands.send(Command::new(response, Action::Close)).await;
        };
        // Both run together, because the queue can be full.
        let _ = timeout(HANDSHAKE_LIMIT, async { tokio::join!(last, writing) }).await;
    }
}

impl Command {
    /// Builds a command for a response that has no place in the request table.
    fn new(response: ResponseEnvelope, action: Action) -> Self {
        Self {
            response,
            action,
            _in_flight: None,
        }
    }
}

impl Session {
    /// Reads requests until the connection must close, and returns the reason.
    async fn read(&mut self, reader: &mut OwnedReadHalf) -> Close {
        loop {
            let Ok(Some(payload)) = read_frame(reader).await else {
                return Close::Silent;
            };
            // The time of the client starts when the engine has the complete frame.
            let received = Instant::now();
            // The set keeps each ended task until somebody asks for it.
            while self.tasks.try_join_next().is_some() {}

            let handled = match decode::<RequestEnvelope>(&payload) {
                Ok(request) => self.handle(request, received).await,
                // A rejected message does not damage the stream, so the connection goes on.
                Err(error) => match refuse_payload(error) {
                    Close::After(response) => self.send(response, Action::None).await,
                    Close::Silent => return Close::Silent,
                },
            };
            if let Err(close) = handled {
                return close;
            }
        }
    }

    /// Answers a request or starts its work.
    async fn handle(&mut self, request: RequestEnvelope, received: Instant) -> Result<(), Close> {
        if !is_handshake(&request.operation) && !self.caller.permits(&request.operation) {
            let message = "the credential does not permit this operation";
            let outcome = Outcome::Error(error(ErrorCode::Unauthorized, message));
            return self
                .respond(request.request_id, outcome, Action::None)
                .await;
        }
        let deadline = received + Duration::from_millis(request.timeout_ms.get());
        let id = request.request_id.clone();
        // This comes before every operation. Otherwise a `cancel` that repeats the ID of its target
        // would stop a request that must go on. Only this function adds requests to the table, so
        // the ID stays unused until `start`.
        if let Err(error) = self.table.check_unused(&id) {
            return self.respond(id, Outcome::Error(error), Action::None).await;
        }
        match request.operation {
            Operation::Hello(_) | Operation::Authenticate(_) => Err(out_of_order(request)),
            // These two need no work, so they also succeed when all places are taken.
            Operation::Cancel(cancel) => {
                self.table.cancel(&cancel.request_id);
                let outcome = Outcome::Result(OperationResult::Cancel);
                self.respond(id, outcome, Action::None).await
            }
            Operation::Unsubscribe(_) => {
                let outcome = Outcome::Result(OperationResult::Unsubscribe);
                self.respond(id, outcome, Action::None).await
            }
            // The engine has no topics yet.
            Operation::Subscribe(_) => {
                let message = "the topic, the workspace or the target does not exist";
                let work = |_request| async { Err(error(ErrorCode::NotFound, message)) };
                self.start(id, deadline, work).await
            }
        }
    }

    /// Starts the work of a request in its own task, so that the reader can go on.
    ///
    /// `work` gets the context of the request and returns the future that does the work.
    async fn start<F, W>(
        &mut self,
        request_id: RequestId,
        deadline: Instant,
        work: F,
    ) -> Result<(), Close>
    where
        F: FnOnce(RequestContext) -> W,
        W: Future<Output = Result<OperationResult, RequestError>> + Send + 'static,
    {
        let in_flight = match self.table.begin(&request_id) {
            Ok(in_flight) => in_flight,
            Err(error) => {
                let outcome = Outcome::Error(error);
                return self.respond(request_id, outcome, Action::None).await;
            }
        };
        let jobs = self.context.jobs.clone();
        let token = in_flight.token.clone();
        let work = work(RequestContext::new(self.caller.clone(), jobs, token));
        let commands = self.commands.clone();
        self.tasks.spawn(async move {
            let outcome = match finish(work, &in_flight.token, deadline).await {
                Ok(result) => Outcome::Result(result),
                Err(error) => Outcome::Error(error),
            };
            let command = Command {
                response: ResponseEnvelope {
                    request_id,
                    outcome,
                },
                action: Action::None,
                _in_flight: Some(in_flight),
            };
            // This fails only when the connection is gone.
            let _ = commands.send(command).await;
        });
        Ok(())
    }

    /// Sends an outcome that is ready.
    async fn respond(
        &self,
        request_id: RequestId,
        outcome: Outcome,
        action: Action,
    ) -> Result<(), Close> {
        let response = ResponseEnvelope {
            request_id,
            outcome,
        };
        self.send(response, action).await
    }

    /// Gives a response to the writer, and waits while the queue is full.
    async fn send(&self, response: ResponseEnvelope, action: Action) -> Result<(), Close> {
        let command = Command::new(response, action);
        self.commands.send(command).await.map_err(|_| Close::Silent)
    }
}

/// Writes all responses of a connection. A client that does not read stops only this function.
async fn write(
    mut writer: OwnedWriteHalf,
    mut queue: mpsc::Receiver<Command>,
) -> Result<(), FrameError> {
    while let Some(command) = queue.recv().await {
        write_frame(&mut writer, &encode_response(command.response)).await?;
        if matches!(command.action, Action::Close) {
            break;
        }
    }
    Ok(())
}

/// Encodes a response. One that does not fit in a frame becomes an error.
fn encode_response(mut response: ResponseEnvelope) -> Vec<u8> {
    let payload = encode(&response).unwrap_or_default();
    if matches!(payload.len(), 1..=MAX_PAYLOAD_BYTES) {
        return payload;
    }
    let message = "the result does not fit in a message";
    response.outcome = Outcome::Error(error(ErrorCode::Internal, message));
    encode(&response).expect("a short error has a JSON form")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_response_above_the_frame_limit_becomes_an_error() {
        let response = |length: usize| ResponseEnvelope {
            request_id: RequestId::new("r-1").unwrap(),
            outcome: Outcome::Error(error(ErrorCode::NotFound, &"a".repeat(length))),
        };
        let overhead = encode_response(response(0)).len();
        let largest = response(MAX_PAYLOAD_BYTES - overhead);
        assert_eq!(encode_response(largest).len(), MAX_PAYLOAD_BYTES);

        let replaced = encode_response(response(MAX_PAYLOAD_BYTES - overhead + 1));
        let replaced: ResponseEnvelope = decode(&replaced).unwrap();
        assert_eq!(replaced.request_id.as_str(), "r-1");
        assert!(
            matches!(replaced.outcome, Outcome::Error(error) if error.code == ErrorCode::Internal)
        );
    }
}

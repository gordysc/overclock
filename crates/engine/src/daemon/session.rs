//! An authenticated connection: a reader that starts requests, and one writer.
//!
//! To add an operation:
//!
//! 1. Add it to the schema, as `crates/protocol/src/client.rs` describes.
//! 2. Decide who can use it, in `Caller::permits` in `access.rs`.
//! 3. Add an arm in `Session::handle` here. Call `Session::start` with a future that gives an
//!    [`Answer`]. The engine drops the future on a cancellation, at the deadline and when the client
//!    leaves. Work that must survive this goes to [`RequestContext::jobs`].
//!
//! The two `match` expressions do not compile until steps 2 and 3 are done.

use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use overclock_protocol::client::{
    ErrorCode, Operation, OperationResult, Outcome, RequestEnvelope, RequestError,
    ResponseEnvelope, Subscribe, SubscribeResult,
};
use overclock_protocol::frame::{FrameError, MAX_PAYLOAD_BYTES, read_frame, write_frame};
use overclock_protocol::ids::{RequestId, SubscriptionId};
use overclock_protocol::message::{decode, encode};
use overclock_protocol::sequence::Sequence;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout};

use super::access::Caller;
use super::connection::{
    Close, Context, HANDSHAKE_LIMIT, is_handshake, out_of_order, refuse_payload,
};
use super::registry::Topics;
use super::requests::{InFlight, MAX_REQUESTS, RequestContext, RequestTable, error, finish};
use super::topics::Updates;

/// The most subscriptions of one connection.
const MAX_SUBSCRIPTIONS: usize = 16;
/// The shortest time between two updates of one subscription. It gives four in one second.
const UPDATE_INTERVAL: Duration = Duration::from_millis(250);

/// The result of a request that succeeded.
struct Answer {
    /// What the client gets.
    result: OperationResult,
    /// The subscription that starts after the response.
    subscription: Option<Active>,
}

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
    /// Starts the updates of a subscription after the response.
    Start(Active),
    /// Stops the updates of a subscription before the response.
    Stop(SubscriptionId),
    /// Ends the connection after the response.
    Close,
}

/// A subscription in the table of the writer.
struct Active {
    /// The ID in each update.
    id: SubscriptionId,
    /// The source of the updates.
    updates: Box<dyn Updates>,
    /// The sequence of the next update.
    sequence: Sequence,
    /// The earliest time of the next update.
    due: Instant,
    /// Frees the place of the subscription.
    _permit: OwnedSemaphorePermit,
}

/// A free place in the table of subscriptions.
struct Place {
    /// The ID of the new subscription.
    id: SubscriptionId,
    /// Wakes the writer.
    wake: Arc<Notify>,
    /// Frees the place.
    permit: OwnedSemaphorePermit,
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
    /// The free places for subscriptions.
    places: Arc<Semaphore>,
    /// The number of the next subscription.
    next_subscription: u64,
    /// Wakes the writer when a subscription has an update.
    wake: Arc<Notify>,
}

/// Serves an authenticated client until it leaves or breaks a rule.
pub(super) async fn run(
    mut reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    caller: Caller,
    context: Arc<Context>,
) {
    let (commands, queue) = mpsc::channel(MAX_REQUESTS);
    let wake = Arc::new(Notify::new());
    let mut session = Session {
        context,
        caller,
        table: RequestTable::default(),
        tasks: JoinSet::new(),
        commands: commands.clone(),
        places: Arc::new(Semaphore::new(MAX_SUBSCRIPTIONS)),
        next_subscription: 1,
        wake: Arc::clone(&wake),
    };
    let mut writing = pin!(write(writer, queue, wake));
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
            Operation::Unsubscribe(unsubscribe) => {
                let outcome = Outcome::Result(OperationResult::Unsubscribe);
                let action = Action::Stop(unsubscribe.subscription_id);
                self.respond(id, outcome, action).await
            }
            Operation::Subscribe(subscribe) => {
                let place = self.place();
                let context = Arc::clone(&self.context);
                // `place?` runs in the task, so an error is the result of the request.
                let work = |request| async move {
                    subscribe_at(place?, subscribe, &context.topics, &request).await
                };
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
        W: Future<Output = Result<Answer, RequestError>> + Send + 'static,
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
            let (outcome, action) = match finish(work, &in_flight.token, deadline).await {
                Ok(answer) => {
                    let action = answer.subscription.map_or(Action::None, Action::Start);
                    (Outcome::Result(answer.result), action)
                }
                Err(error) => (Outcome::Error(error), Action::None),
            };
            let command = Command {
                response: ResponseEnvelope {
                    request_id,
                    outcome,
                },
                action,
                _in_flight: Some(in_flight),
            };
            // This fails only when the connection is gone.
            let _ = commands.send(command).await;
        });
        Ok(())
    }

    /// Takes a place for one more subscription.
    fn place(&mut self) -> Result<Place, RequestError> {
        let permit = Arc::clone(&self.places).try_acquire_owned().map_err(|_| {
            let message = "the connection has too many subscriptions";
            error(ErrorCode::Overloaded, message)
        })?;
        let id = format!("s-{}", self.next_subscription);
        self.next_subscription += 1;
        Ok(Place {
            id: SubscriptionId::new(id).expect("a letter and a number make a valid ID"),
            wake: Arc::clone(&self.wake),
            permit,
        })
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

/// Does the work of a `subscribe`.
async fn subscribe_at(
    place: Place,
    subscribe: Subscribe,
    topics: &Topics,
    request: &RequestContext,
) -> Result<Answer, RequestError> {
    let Place { id, wake, permit } = place;
    let updates = topics.subscribe(subscribe, request, wake).await?;
    if !updates.snapshot_fits(&id) {
        let message = "the state of the topic does not fit in a message";
        return Err(error(ErrorCode::Internal, message));
    }
    let result = SubscribeResult {
        subscription_id: id.clone(),
    };
    Ok(Answer {
        result: OperationResult::Subscribe(result),
        subscription: Some(Active {
            id,
            updates,
            sequence: Sequence::MIN,
            due: Instant::now(),
            _permit: permit,
        }),
    })
}

/// Writes all responses and updates of a connection.
///
/// One task writes everything, so a response always comes before the first update of its
/// subscription. A client that does not read stops only this function.
async fn write(
    mut writer: OwnedWriteHalf,
    mut queue: mpsc::Receiver<Command>,
    wake: Arc<Notify>,
) -> Result<(), FrameError> {
    let mut active: Vec<Active> = Vec::new();
    loop {
        // Responses come first. The clock has a limit for updates, but not for responses.
        let command = match queue.try_recv() {
            Ok(command) => Some(command),
            Err(_) => {
                let pending = active.iter().enumerate();
                let pending = pending.filter(|(_, each)| each.updates.is_pending());
                // The lowest time belongs to the subscription that waited longest.
                let next = pending.min_by_key(|(_, each)| each.due);
                match next.map(|(index, each)| (index, each.due)) {
                    Some((index, due)) if due <= Instant::now() => {
                        if !active[index].write_update(&mut writer).await? {
                            active.remove(index);
                        }
                        continue;
                    }
                    next => {
                        let due = next.map(|(_, due)| due);
                        tokio::select! {
                            command = queue.recv() => command,
                            () = wake.notified() => continue,
                            // `select!` evaluates the argument also when the condition is false.
                            () = sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                                continue;
                            }
                        }
                    }
                }
            }
        };
        let Some(command) = command else {
            return Ok(());
        };
        if let Action::Stop(id) = &command.action {
            active.retain(|each| each.id != *id);
        }
        write_frame(&mut writer, &encode_response(command.response)).await?;
        match command.action {
            Action::Start(subscription) => active.push(subscription),
            Action::Close => return Ok(()),
            Action::None | Action::Stop(_) => {}
        }
    }
}

impl Active {
    /// Writes the update that waits. Returns whether more can follow.
    async fn write_update(&mut self, writer: &mut OwnedWriteHalf) -> Result<bool, FrameError> {
        let Some(update) = self.updates.take(&self.id, self.sequence) else {
            return Ok(true);
        };
        write_frame(writer, &update.payload).await?;
        // The time after the write counts, so a slow write does not bring two updates together.
        self.due = Instant::now() + UPDATE_INTERVAL;
        self.sequence = self.sequence.next().expect("2^53 updates take too long");
        Ok(!update.last)
    }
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

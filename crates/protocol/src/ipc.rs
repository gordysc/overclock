//! The client end of the private connection to the engine.
//!
//! [`Client::connect_or_launch`] finds the engine of the user, or starts it. [`Client::request`]
//! sends one operation, and [`Client::subscribe`] watches a topic.
//!
//! A client has one connection. When it ends, each call gives [`ClientError::Closed`]. Connect again
//! then, and subscribe again. A different [`Client::engine`] means that the engine restarted.

mod connect;
mod launch;
mod subscription;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::Deserialize;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::timeout;

pub use self::connect::{ConnectError, Credential};
pub use self::subscription::Subscription;
use crate::client::{
    Cancel, Operation, OperationResult, Outcome, RequestEnvelope, RequestError, ResponseEnvelope,
    Subscribe, Unsubscribe,
};
use crate::frame::{read_frame, write_frame};
use crate::ids::{EngineInstanceId, RequestId, SubscriptionId};
use crate::message::{decode, encode};
use crate::units::TimeoutMillis;

/// The extra time that the client waits for an answer. The engine also keeps the timeout, and its
/// answer tells more than the silence of this side.
const ANSWER_MARGIN: Duration = Duration::from_secs(1);
/// The most updates of one subscription that wait for its reader. The engine sends at most four in a
/// second, so a reader can stop for two seconds.
const MAX_WAITING_UPDATES: usize = 8;

/// The reason that a request or a subscription failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    /// The engine answered with an error.
    #[error("the engine refused the request: {}", .0.message)]
    Refused(RequestError),
    /// The engine did not answer in time. Nobody knows whether it did the work.
    #[error("the engine did not answer in time")]
    NoAnswer,
    /// The connection ended. Nobody knows whether the engine did the work.
    #[error("the connection to the engine ended")]
    Closed,
    /// The engine sent a message that breaks the contract. The value is the broken rule, without a
    /// part of the message.
    #[error("the engine sent an invalid message: {0}")]
    InvalidMessage(&'static str),
}

/// A connection to the engine. Clones are cheap and share the connection.
///
/// The connection closes when the last clone and the last [`Subscription`] are dropped.
#[derive(Debug, Clone)]
pub struct Client(Arc<Connection>);

/// What all clones of a [`Client`] share.
#[derive(Debug)]
struct Connection {
    /// The engine at the other end.
    engine: EngineInstanceId,
    /// The requests and the subscriptions.
    link: Arc<Link>,
    /// The task that reads and writes. It ends when the set is dropped, which closes the socket.
    _task: JoinSet<()>,
}

/// The state that the callers share with the task. It is `None` after the connection ended.
#[derive(Debug)]
struct Link(Mutex<Option<Open>>);

/// The state of an open connection.
#[derive(Debug)]
struct Open {
    /// The payloads that wait for the writer. Each call adds at most two, so the callers limit the
    /// length. A `Drop` cannot wait for a free place in a bounded queue.
    outgoing: mpsc::UnboundedSender<Vec<u8>>,
    /// The number of the next request.
    next_request: u64,
    /// The requests without an answer.
    pending: HashMap<RequestId, Pending>,
    /// The queue of each subscription.
    subscriptions: HashMap<SubscriptionId, mpsc::Sender<Vec<u8>>>,
}

/// The answer to one request.
type Answer = Result<OperationResult, ClientError>;

/// A request that waits for its answer.
#[derive(Debug)]
struct Pending {
    /// Gives the answer to the caller.
    answer: oneshot::Sender<Answer>,
    /// The queue for the updates, if the request is a `subscribe`.
    updates: Option<mpsc::Sender<Vec<u8>>>,
}

/// A request of one caller. If the caller drops it early, the engine stops the work.
struct InFlight {
    /// The connection.
    connection: Arc<Connection>,
    /// The ID of the request.
    request_id: RequestId,
    /// The time that the engine has.
    timeout: TimeoutMillis,
    /// Gets the answer.
    answer: oneshot::Receiver<Answer>,
}

impl Client {
    /// Takes over a stream after the handshake.
    fn new(stream: UnixStream, engine: EngineInstanceId) -> Self {
        let (outgoing, queue) = mpsc::unbounded_channel();
        let link = Arc::new(Link(Mutex::new(Some(Open {
            outgoing,
            next_request: 1,
            pending: HashMap::new(),
            subscriptions: HashMap::new(),
        }))));
        let mut task = JoinSet::new();
        task.spawn(run(stream, CloseOnDrop(Arc::clone(&link)), queue));
        Self(Arc::new(Connection {
            engine,
            link,
            _task: task,
        }))
    }

    /// Returns the ID of the engine. A restarted engine has a new one.
    pub fn engine(&self) -> &EngineInstanceId {
        &self.0.engine
    }

    /// Sends an operation and waits for its result. Many requests can wait at the same time.
    ///
    /// If the caller drops the future, the client cancels the request. Use
    /// [`subscribe`](Self::subscribe) for [`Operation::Subscribe`], because nobody reads the updates
    /// otherwise.
    ///
    /// # Errors
    ///
    /// Returns an error when the engine refuses the request, does not answer, or is gone.
    pub async fn request(&self, operation: Operation, timeout: TimeoutMillis) -> Answer {
        self.start(operation, timeout, None)?.wait().await
    }

    /// Starts the updates of a topic. `S` is the state of the topic and `D` is a change of it.
    ///
    /// If the caller drops the future, the client also stops a subscription that just started.
    ///
    /// # Errors
    ///
    /// Returns an error when the engine refuses the request, does not answer, or is gone.
    pub async fn subscribe<S, D>(
        &self,
        subscribe: Subscribe,
        timeout: TimeoutMillis,
    ) -> Result<Subscription<S, D>, ClientError> {
        let (sender, updates) = mpsc::channel(MAX_WAITING_UPDATES);
        let request = self.start(Operation::Subscribe(subscribe), timeout, Some(sender))?;
        match request.wait().await? {
            OperationResult::Subscribe(result) => Ok(Subscription::new(
                Arc::clone(&self.0),
                result.subscription_id,
                updates,
            )),
            _ => Err(ClientError::InvalidMessage("wrong_result")),
        }
    }

    /// Sends an operation.
    fn start(
        &self,
        operation: Operation,
        timeout: TimeoutMillis,
        updates: Option<mpsc::Sender<Vec<u8>>>,
    ) -> Result<InFlight, ClientError> {
        let (sender, answer) = oneshot::channel();
        // The reader also needs the lock, so it cannot get the answer before the entry exists.
        let mut link = self.0.link.lock();
        let open = link.as_mut().ok_or(ClientError::Closed)?;
        let request_id = open.send(operation, timeout);
        let pending = Pending {
            answer: sender,
            updates,
        };
        open.pending.insert(request_id.clone(), pending);
        Ok(InFlight {
            connection: Arc::clone(&self.0),
            request_id,
            timeout,
            answer,
        })
    }
}

impl InFlight {
    /// Waits for the answer.
    async fn wait(mut self) -> Answer {
        let limit = Duration::from(self.timeout) + ANSWER_MARGIN;
        match timeout(limit, &mut self.answer).await {
            Ok(Ok(answer)) => answer,
            // The sender is dropped without an answer only when the connection ends.
            Ok(Err(_)) => Err(ClientError::Closed),
            Err(_) => Err(ClientError::NoAnswer),
        }
    }
}

// This runs after each request. It has an effect only when the caller did not get the answer.
impl Drop for InFlight {
    fn drop(&mut self) {
        let mut link = self.connection.link.lock();
        let Some(open) = link.as_mut() else { return };
        if open.pending.remove(&self.request_id).is_some() {
            let request_id = self.request_id.clone();
            open.send(Operation::Cancel(Cancel { request_id }), TimeoutMillis::MAX);
        } else if let Ok(Ok(OperationResult::Subscribe(result))) = self.answer.try_recv() {
            // The answer is here, but nobody took it.
            open.end(result.subscription_id);
        }
    }
}

impl Link {
    /// Locks the state.
    fn lock(&self) -> MutexGuard<'_, Option<Open>> {
        self.0.lock().expect("lock poisoned")
    }

    /// Gives a message to its receiver. Returns false when the stream is not usable any more.
    fn receive(&self, payload: Vec<u8>) -> bool {
        /// The field that makes a message an update. The type of its state is not known here.
        #[derive(Deserialize)]
        struct Route {
            /// The subscription, if the message is an update.
            subscription_id: Option<SubscriptionId>,
        }

        let Ok(route) = serde_json::from_slice::<Route>(&payload) else {
            return false;
        };
        let mut link = self.lock();
        let Some(open) = link.as_mut() else {
            return false;
        };
        if let Some(id) = route.subscription_id {
            open.update(id, payload);
            return true;
        }
        match decode::<ResponseEnvelope>(&payload) {
            Ok(response) => {
                let answer = match response.outcome {
                    Outcome::Result(result) => Ok(result),
                    Outcome::Error(error) => Err(ClientError::Refused(error)),
                };
                open.answer(&response.request_id, answer);
                true
            }
            // Only the request with this answer fails. Without an ID, nobody knows which one.
            Err(error) => error.request_id.is_some_and(|id| {
                let invalid = ClientError::InvalidMessage(error.reason.category());
                open.answer(&id, Err(invalid));
                true
            }),
        }
    }
}

impl Open {
    /// Sends an operation and returns the ID of the request.
    fn send(&mut self, operation: Operation, timeout_ms: TimeoutMillis) -> RequestId {
        let request_id = RequestId::new(format!("r-{}", self.next_request))
            .expect("a letter and a number make a valid ID");
        self.next_request += 1;
        let request = RequestEnvelope {
            request_id: request_id.clone(),
            timeout_ms,
            operation,
        };
        let payload = encode(&request).expect("a request has a JSON form");
        // This fails only when the task is gone. The state then becomes `None` at once.
        let _ = self.outgoing.send(payload);
        request_id
    }

    /// Gives an answer to its caller.
    fn answer(&mut self, request_id: &RequestId, answer: Answer) {
        let subscription = match &answer {
            Ok(OperationResult::Subscribe(result)) => Some(result.subscription_id.clone()),
            _ => None,
        };
        let Some(pending) = self.pending.remove(request_id) else {
            // The caller left. Its `cancel` came too late to stop the subscription.
            if let Some(id) = subscription {
                self.end(id);
            }
            return;
        };
        // The queue must exist before the next message, because that can be the first update.
        if let (Some(id), Some(updates)) = (subscription, pending.updates) {
            self.subscriptions.insert(id, updates);
        }
        // The receiver exists, because its `Drop` removes the entry first.
        let _ = pending.answer.send(answer);
    }

    /// Gives an update to its subscription. It never waits for a slow reader.
    fn update(&mut self, id: SubscriptionId, payload: Vec<u8>) {
        // An update can be on its way when the subscription ends.
        let Some(updates) = self.subscriptions.get(&id) else {
            return;
        };
        if updates.try_send(payload).is_err() {
            self.end(id);
        }
    }

    /// Stops a subscription at both ends. Its reader gets the updates that wait, and then a gap.
    fn end(&mut self, subscription_id: SubscriptionId) {
        self.subscriptions.remove(&subscription_id);
        let unsubscribe = Operation::Unsubscribe(Unsubscribe { subscription_id });
        // Nobody waits for the answer, so `answer` ignores it.
        self.send(unsubscribe, TimeoutMillis::MAX);
    }
}

/// Marks the connection as ended when the task ends for any reason.
struct CloseOnDrop(Arc<Link>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        // This drops the sender of each answer and of each queue, which wakes their receivers.
        self.0.lock().take();
    }
}

/// Reads and writes until one of them ends.
async fn run(stream: UnixStream, link: CloseOnDrop, queue: mpsc::UnboundedReceiver<Vec<u8>>) {
    let (reader, writer) = stream.into_split();
    tokio::select! {
        () = read(reader, &link.0) => {}
        () = write(writer, queue) => {}
    }
}

/// Reads messages until the stream ends or breaks.
async fn read(mut reader: OwnedReadHalf, link: &Link) {
    while let Ok(Some(payload)) = read_frame(&mut reader).await {
        if !link.receive(payload) {
            return;
        }
    }
}

/// Writes payloads until the stream breaks.
async fn write(mut writer: OwnedWriteHalf, mut queue: mpsc::UnboundedReceiver<Vec<u8>>) {
    while let Some(payload) = queue.recv().await {
        if write_frame(&mut writer, &payload).await.is_err() {
            return;
        }
    }
}

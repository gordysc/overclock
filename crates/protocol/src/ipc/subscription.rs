//! The updates of one topic.

use std::marker::PhantomData;
use std::sync::Arc;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::mpsc;

use super::{ClientError, Connection};
use crate::client::{Update, UpdateEnvelope};
use crate::ids::SubscriptionId;
use crate::message::decode;
use crate::sequence::Sequence;

/// The updates of one topic. Dropping it stops the updates.
///
/// `S` is the state of the topic and `D` is a change of it.
#[derive(Debug)]
pub struct Subscription<S, D> {
    /// Keeps the connection open.
    connection: Arc<Connection>,
    /// The ID of the subscription.
    id: SubscriptionId,
    /// The payloads that wait. The task decodes none of them, because it does not know `S` and `D`.
    updates: mpsc::Receiver<Vec<u8>>,
    /// The sequence of the next update, or `None` after the last one.
    expected: Option<Sequence>,
    // The compiler refuses a type parameter that no field uses. The function type says that the
    // value gives `S` and `D`, but does not hold them.
    /// The types of the updates.
    types: PhantomData<fn() -> (S, D)>,
}

impl<S, D> Subscription<S, D> {
    /// Starts with the first update.
    pub(super) fn new(
        connection: Arc<Connection>,
        id: SubscriptionId,
        updates: mpsc::Receiver<Vec<u8>>,
    ) -> Self {
        Self {
            connection,
            id,
            updates,
            expected: Some(Sequence::MIN),
            types: PhantomData,
        }
    }

    /// Stops the updates at the engine, unless they already stopped.
    fn stop(&self) {
        let mut link = self.connection.link.lock();
        if let Some(open) = link.as_mut()
            && open.subscriptions.contains_key(&self.id)
        {
            open.end(self.id.clone());
        }
    }
}

impl<S, D> Subscription<S, D>
where
    S: Serialize + DeserializeOwned,
    D: Serialize + DeserializeOwned,
{
    /// Waits for the next update, or returns `None` after the last one.
    ///
    /// The last one is always [`Update::Gap`]. It comes when the engine cannot send every change,
    /// when this reader is too slow, and when the connection ends. Subscribe again after it. If the
    /// connection ended, that call gives [`ClientError::Closed`].
    ///
    /// The caller can drop the future and loses no update.
    ///
    /// # Errors
    ///
    /// Returns an error when the update does not have the types `S` and `D`. The subscription ends
    /// then, and a new one would fail in the same way.
    pub async fn next(&mut self) -> Result<Option<Update<S, D>>, ClientError> {
        let Some(expected) = self.expected else {
            return Ok(None);
        };
        let received = self.updates.recv().await;
        // Each early return below is the end.
        self.expected = None;
        // The queue closes without a gap from the engine when the connection or this reader fails.
        let Some(payload) = received else {
            return Ok(Some(Update::Gap));
        };
        // The engine does not know about the two failures below. The caller can keep this value for a
        // long time, so the engine must not wait for the `Drop` to stop.
        let update = decode::<UpdateEnvelope<S, D>>(&payload).map_err(|error| {
            self.stop();
            ClientError::InvalidMessage(error.reason.category())
        })?;
        if update.sequence != expected {
            self.stop();
            return Ok(Some(Update::Gap));
        }
        if !matches!(update.update, Update::Gap) {
            self.expected = expected.next();
        }
        Ok(Some(update.update))
    }
}

impl<S, D> Drop for Subscription<S, D> {
    fn drop(&mut self) {
        self.stop();
    }
}

//! The schema between a client and the engine: requests, responses and subscription updates.
//!
//! To add an operation, add a variant and a fixture in `contracts/client` for the request and for
//! the result. Then regenerate the TypeScript bindings, as `docs/development.md` describes.

use serde::de::{DeserializeOwned, Error};
use serde::{Deserialize, Deserializer, Serialize};

use crate::ids::{
    EngineInstanceId, GrantId, RequestId, Secret, SubscriptionId, TargetId, TopicName, UnknownCode,
    WorkspaceId,
};
use crate::message::{Envelope, InvalidMessageError};
use crate::sequence::Sequence;
use crate::units::{InvalidNumberError, TimeoutMillis, integer_type};
use crate::version::{Capabilities, ProtocolVersion};

/// The version of this schema.
pub const VERSION: ProtocolVersion = ProtocolVersion { major: 1, minor: 0 };

integer_type!(
    /// The time in milliseconds to wait before a retry. The maximum is ten minutes.
    RetryAfterMillis,
    1,
    600_000
);

/// A message from a client to the engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct RequestEnvelope {
    /// The ID of this request. The client selects a new one for each request.
    pub request_id: RequestId,
    /// The time that the engine has to answer.
    pub timeout_ms: TimeoutMillis,
    /// The operation.
    pub operation: Operation,
}

/// What a client can ask. The `type` field holds the variant name in snake case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Operation {
    /// Opens the connection with the capabilities of the client. It is the first request.
    Hello(Capabilities),
    /// Proves which credential the client has. It is the second request.
    Authenticate(Authenticate),
    /// Starts the updates of one topic.
    Subscribe(Subscribe),
    /// Stops the updates of one subscription.
    Unsubscribe(Unsubscribe),
    /// Stops the work for one request. It never stops a capture.
    Cancel(Cancel),
}

/// The credential of the client.
///
/// No field states a role. The engine derives the access from the credential that the secret
/// matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct Authenticate {
    /// The secret of the credential.
    pub secret: Secret,
    /// The grant that the credential belongs to. Absent for the management credential of the local
    /// user.
    #[serde(skip_serializing_if = "Option::is_none")]
    // Without this line, the TypeScript type also has `null`, which a client never sends.
    #[cfg_attr(test, specta(optional, type = GrantId))]
    pub grant_id: Option<GrantId>,
}

/// Names the state to watch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct Subscribe {
    /// The kind of state.
    pub topic: TopicName,
    /// The workspace that the state belongs to.
    pub workspace_id: WorkspaceId,
    /// The selected target. Absent for a topic about the complete workspace.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, specta(optional, type = TargetId))]
    pub target_id: Option<TargetId>,
}

/// Names the subscription to stop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct Unsubscribe {
    /// The subscription to stop. An unknown one, or one that already ended, is not an error.
    pub subscription_id: SubscriptionId,
}

/// Names the request to cancel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct Cancel {
    /// The request to cancel. A request that already ended is not an error.
    pub request_id: RequestId,
}

/// The answer of the engine to one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct ResponseEnvelope {
    /// The request that this response answers.
    pub request_id: RequestId,
    /// The result or the error. `flatten` puts its one field beside the request ID.
    #[serde(flatten)]
    pub outcome: Outcome,
}

/// A response has a `result` field or an `error` field, and never both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The operation succeeded.
    Result(OperationResult),
    /// The operation failed.
    Error(RequestError),
}

// The derived code takes the first of the two fields and ignores the other one.
impl<'de> Deserialize<'de> for Outcome {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        /// Both fields, as the sender wrote them.
        #[derive(Deserialize)]
        struct Fields {
            /// The result, if any.
            result: Option<OperationResult>,
            /// The error, if any.
            error: Option<RequestError>,
        }

        let fields = Fields::deserialize(deserializer)?;
        match (fields.result, fields.error) {
            (Some(result), None) => Ok(Self::Result(result)),
            (None, Some(error)) => Ok(Self::Error(error)),
            (Some(_), Some(_)) => Err(D::Error::custom("the response has a result and an error")),
            (None, None) => Err(D::Error::custom("the response has no result and no error")),
        }
    }
}

/// The result of an operation. The `type` field repeats the type of the operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OperationResult {
    /// The identity and the capabilities of the engine.
    Hello(HelloResult),
    /// The engine accepted the credential.
    Authenticate,
    /// The new subscription. Its first update comes after this response.
    Subscribe(SubscribeResult),
    /// The subscription has ended.
    Unsubscribe,
    /// The engine accepted the cancellation. The cancelled request still gets its own response.
    Cancel,
}

/// The engine that answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct HelloResult {
    /// This run of the engine. A new ID means that subscriptions and other live state are gone.
    pub engine_instance_id: EngineInstanceId,
    /// What the engine can do. Each peer calculates the common part.
    pub capabilities: Capabilities,
}

/// The subscription that the engine started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct SubscribeResult {
    /// The ID in each update of the subscription.
    pub subscription_id: SubscriptionId,
}

/// The reason that a request failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct RequestError {
    /// The stable code. Programs use this field only.
    pub code: ErrorCode,
    /// Text for a person, without private data from the target.
    pub message: String,
    /// The time to wait before a retry. Absent when the engine has no estimate.
    #[serde(skip_serializing_if = "Option::is_none")]
    // Without this line, the TypeScript type also has `null`, which the engine never sends.
    #[cfg_attr(test, specta(optional, type = RetryAfterMillis))]
    pub retry_after_ms: Option<RetryAfterMillis>,
}

/// The stable codes of a [`RequestError`]. They are separate from the fault codes of a worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The client has a major version that the engine cannot read.
    IncompatibleVersion,
    /// The engine does not know the operation.
    UnknownOperation,
    /// The request is not valid.
    InvalidRequest,
    /// The timeout of the request ended first.
    DeadlineExceeded,
    /// The client cancelled the request.
    Cancelled,
    /// The engine has too much work. `retry_after_ms` tells when to send the request again.
    Overloaded,
    /// The credential is not valid, or it does not permit the operation.
    Unauthorized,
    /// The engine does not have the object that the request names, or the client has no access to it.
    NotFound,
    /// The engine has a defect.
    Internal,
    /// A code that this version does not know.
    // `untagged` makes serde try this variant last.
    #[serde(untagged)]
    Unknown(UnknownCode),
}

/// A message from the engine about one subscription. `S` is a full state and `D` is a change of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
pub struct UpdateEnvelope<S, D> {
    /// The subscription that the update belongs to.
    pub subscription_id: SubscriptionId,
    /// The position of this update in the subscription.
    pub sequence: Sequence,
    /// The update.
    pub update: Update<S, D>,
}

/// A change of the state that a client subscribed to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(specta::Type))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Update<S, D> {
    /// The full state. It replaces the state that the client has.
    Snapshot {
        /// The state.
        state: S,
    },
    /// The changes since the previous update.
    Delta {
        /// The changes.
        changes: D,
    },
    /// The engine cannot send every update, for example because the client is slow. This is the last
    /// update of the subscription. To continue, the client subscribes again and gets a new snapshot.
    Gap,
}

impl Envelope for RequestEnvelope {
    const SCHEMA: &'static str = "client";
    const MAJOR: u32 = VERSION.major;
    const MESSAGE_FIELD: &'static str = "operation";
    type Message = Operation;

    fn validate(&self) -> Result<(), InvalidMessageError> {
        // No operation has a rule between its fields.
        Ok(())
    }
}

impl Envelope for ResponseEnvelope {
    const SCHEMA: &'static str = "client";
    const MAJOR: u32 = VERSION.major;
    // An error has a fixed form, so only a result can have an unknown type.
    const MESSAGE_FIELD: &'static str = "result";
    type Message = OperationResult;

    fn validate(&self) -> Result<(), InvalidMessageError> {
        // The types express every rule.
        Ok(())
    }
}

impl<S, D> Envelope for UpdateEnvelope<S, D>
where
    S: Serialize + DeserializeOwned,
    D: Serialize + DeserializeOwned,
{
    const SCHEMA: &'static str = "client";
    const MAJOR: u32 = VERSION.major;
    const MESSAGE_FIELD: &'static str = "update";
    type Message = Update<S, D>;

    fn validate(&self) -> Result<(), InvalidMessageError> {
        // The types express every rule.
        Ok(())
    }
}

//! One client: the handshake and then its requests.

use std::time::Duration;

use overclock_protocol::client::{
    ErrorCode, HelloResult, Operation, OperationResult, Outcome, RequestEnvelope, RequestError,
    ResponseEnvelope,
};
use overclock_protocol::frame::{read_frame, write_frame};
use overclock_protocol::ids::{EngineInstanceId, RequestId};
use overclock_protocol::message::{DecodeError, DecodeFailure, decode, encode};
use overclock_protocol::version::Capabilities;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::timeout;

use super::access::{Caller, Credentials};
use super::activity::{Activity, ActivityGuard};

/// The time that a client has for the complete handshake.
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(5);

/// What all connections of one engine share.
pub(super) struct Context {
    /// This run of the engine.
    pub(super) instance_id: EngineInstanceId,
    /// The schema version and the features of the engine.
    pub(super) capabilities: Capabilities,
    /// The credentials that the engine accepts.
    pub(super) credentials: Credentials,
    /// Each authenticated client keeps the engine running.
    pub(super) activity: Activity,
}

/// The reason to end a connection.
enum Close {
    /// The client left, or sent something that has no request ID to answer.
    Silent,
    /// The client gets this response first.
    After(ResponseEnvelope),
}

/// Serves one client until it leaves or breaks a rule. The connection closes when this returns.
pub(super) async fn serve(stream: UnixStream, context: &Context) {
    let (mut reader, mut writer) = stream.into_split();
    let handshake = handshake(&mut reader, &mut writer, context);
    // One limit covers all steps. A client cannot get more time with a slow first step.
    let close = match timeout(HANDSHAKE_LIMIT, handshake).await {
        Err(_) => Close::Silent,
        Ok(Err(close)) => close,
        // `_active` drops at the end of this arm, after the last request.
        Ok(Ok((caller, _active))) => {
            tracing::info!(%caller, "a client authenticated");
            answer_requests(&mut reader, &mut writer, &caller).await
        }
    };
    if let Close::After(response) = close {
        // The client can be gone already, and then nobody needs the response.
        let _ = timeout(HANDSHAKE_LIMIT, send(&mut writer, &response)).await;
    }
}

/// Receives `hello` and then `authenticate`.
async fn handshake(
    reader: &mut OwnedReadHalf,
    writer: &mut OwnedWriteHalf,
    context: &Context,
) -> Result<(Caller, ActivityGuard), Close> {
    let hello = receive_first(reader).await?;
    let Operation::Hello(theirs) = &hello.operation else {
        return Err(out_of_order(hello));
    };
    if context.capabilities.negotiate(theirs).is_err() {
        let code = ErrorCode::IncompatibleVersion;
        return Err(refuse(hello.request_id, code, INCOMPATIBLE));
    }
    let result = OperationResult::Hello(HelloResult {
        engine_instance_id: context.instance_id.clone(),
        capabilities: context.capabilities.clone(),
    });
    send(writer, &success(hello.request_id, result)).await?;

    let request = receive_first(reader).await?;
    let Operation::Authenticate(credential) = &request.operation else {
        return Err(out_of_order(request));
    };
    let Some(caller) = context.credentials.verify(credential) else {
        // One text for an unknown grant and a wrong secret, so a client cannot search for grants.
        let code = ErrorCode::Unauthorized;
        return Err(refuse(
            request.request_id,
            code,
            "the credential is not valid",
        ));
    };
    // The guard comes before the response. A client that has the response thus keeps the engine
    // running. An engine that already stops closes the connection, and the client starts a new one.
    let active = context.activity.hold().ok_or(Close::Silent)?;
    let result = OperationResult::Authenticate;
    send(writer, &success(request.request_id, result)).await?;
    Ok((caller, active))
}

/// Answers the requests of an authenticated client, and returns the reason to close.
async fn answer_requests(
    reader: &mut OwnedReadHalf,
    writer: &mut OwnedWriteHalf,
    caller: &Caller,
) -> Close {
    loop {
        let Ok(Some(payload)) = read_frame(reader).await else {
            return Close::Silent;
        };
        let response = match decode::<RequestEnvelope>(&payload) {
            Ok(request) if is_handshake(&request.operation) => return out_of_order(request),
            Ok(request) => ResponseEnvelope {
                outcome: answer(&request.operation, caller),
                request_id: request.request_id,
            },
            // A rejected message does not damage the stream, so the connection goes on.
            Err(error) => match refuse_payload(error) {
                Close::After(response) => response,
                Close::Silent => return Close::Silent,
            },
        };
        if let Err(close) = send(writer, &response).await {
            return close;
        }
    }
}

/// Does the work of one request.
fn answer(operation: &Operation, caller: &Caller) -> Outcome {
    if !caller.permits(operation) {
        return failure(
            ErrorCode::Unauthorized,
            "the credential does not permit this operation",
        );
    }
    match operation {
        Operation::Hello(_) | Operation::Authenticate(_) => {
            failure(ErrorCode::InvalidRequest, OUT_OF_ORDER)
        }
        // The engine has no topics yet.
        Operation::Subscribe(_) => failure(
            ErrorCode::NotFound,
            "the topic, the workspace or the target does not exist",
        ),
        Operation::Unsubscribe(_) => Outcome::Result(OperationResult::Unsubscribe),
        // Each request ends before the engine reads the next one, so nothing is left to cancel.
        Operation::Cancel(_) => Outcome::Result(OperationResult::Cancel),
    }
}

/// Tells whether the operation is a step of the handshake.
fn is_handshake(operation: &Operation) -> bool {
    matches!(operation, Operation::Hello(_) | Operation::Authenticate(_))
}

/// The text for a client with a different major version.
const INCOMPATIBLE: &str = "the major version of the client is not compatible with the engine";
/// The text for a handshake step at the wrong time.
const OUT_OF_ORDER: &str = "a client sends hello first, authenticate second, and each one time";

/// Refuses a request that breaks the order of the handshake.
fn out_of_order(request: RequestEnvelope) -> Close {
    let (code, message) = if is_handshake(&request.operation) {
        (ErrorCode::InvalidRequest, OUT_OF_ORDER)
    } else {
        (
            ErrorCode::Unauthorized,
            "the client must authenticate first",
        )
    };
    refuse(request.request_id, code, message)
}

/// Refuses a payload that is not a request.
///
/// The text of `error` can repeat values from the payload, so the response has a fixed text for each
/// kind of failure.
fn refuse_payload(error: DecodeError) -> Close {
    let Some(request_id) = error.request_id else {
        return Close::Silent;
    };
    let (code, message) = match error.reason {
        DecodeFailure::UnsupportedMajor(_) => (ErrorCode::IncompatibleVersion, INCOMPATIBLE),
        DecodeFailure::UnknownType(_) => (
            ErrorCode::UnknownOperation,
            "the engine does not know this operation",
        ),
        DecodeFailure::MalformedJson(_)
        | DecodeFailure::InvalidHeader(_)
        | DecodeFailure::WrongSchema(_)
        | DecodeFailure::InvalidBody(_)
        | DecodeFailure::InvalidMessage(_) => {
            (ErrorCode::InvalidRequest, "the request is not valid")
        }
    };
    refuse(request_id, code, message)
}

/// Reads one request of the handshake.
async fn receive_first(reader: &mut OwnedReadHalf) -> Result<RequestEnvelope, Close> {
    match read_frame(reader).await {
        Ok(Some(payload)) => decode(&payload).map_err(refuse_payload),
        _ => Err(Close::Silent),
    }
}

/// Writes one response. A client that does not read stops only its own connection.
async fn send(writer: &mut OwnedWriteHalf, response: &ResponseEnvelope) -> Result<(), Close> {
    let payload = encode(response).map_err(|_| Close::Silent)?;
    let written = write_frame(writer, &payload).await;
    written.map_err(|_| Close::Silent)
}

/// Builds the response of a request that succeeded.
fn success(request_id: RequestId, result: OperationResult) -> ResponseEnvelope {
    let outcome = Outcome::Result(result);
    ResponseEnvelope {
        request_id,
        outcome,
    }
}

/// Builds an error response after which the connection closes.
fn refuse(request_id: RequestId, code: ErrorCode, message: &str) -> Close {
    let outcome = failure(code, message);
    Close::After(ResponseEnvelope {
        request_id,
        outcome,
    })
}

/// Builds the outcome of a request that failed.
fn failure(code: ErrorCode, message: &str) -> Outcome {
    Outcome::Error(RequestError {
        code,
        message: message.to_owned(),
        retry_after_ms: None,
    })
}

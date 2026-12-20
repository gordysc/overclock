//! Finds the engine of the user, or starts it.

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

use tokio::net::UnixStream;
use tokio::time::{sleep, timeout};

use super::Client;
use super::launch::{LaunchedEngine, log_tail};
use crate::client::{
    Authenticate, ErrorCode, Operation, OperationResult, Outcome, RequestEnvelope, RequestError,
    ResponseEnvelope, VERSION,
};
use crate::endpoint::{Directories, DirectoryError, LockFile, effective_uid};
use crate::frame::{FrameError, read_frame, write_frame};
use crate::ids::{GrantId, InvalidSecretError, RequestId, Secret};
use crate::message::{DecodeFailure, decode, encode};
use crate::units::TimeoutMillis;
use crate::version::Capabilities;

/// The time between two attempts to connect.
const POLL: Duration = Duration::from_millis(20);

/// What the client proves to the engine.
#[derive(Debug, Clone)]
pub enum Credential {
    /// The credential of the local user, for the desktop and the CLI. The client reads it from the
    /// runtime directory, because each run of the engine has a new one.
    Management,
    /// The credential of one grant, for an agent.
    Grant {
        /// The grant.
        grant_id: GrantId,
        /// Its secret.
        secret: Secret,
    },
}

/// The reason that a client has no connection.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    /// The system would search `PATH` for the program, where another one can have the same name.
    #[error("the path of the engine program {0:?} is not absolute")]
    RelativeProgram(PathBuf),
    /// A directory is not private or not usable.
    #[error(transparent)]
    Directory(#[from] DirectoryError),
    /// A process of a different user listens. The client sent nothing to it.
    #[error("{0:?} belongs to a process of a different user")]
    ForeignEngine(PathBuf),
    /// The client and the engine have different major versions.
    #[error("the running engine has a version that is not compatible. Stop it and try again")]
    Incompatible,
    /// The engine refused the handshake. [`ErrorCode::Unauthorized`] means that the credential is
    /// not valid.
    #[error("the engine refused the client: {}", .0.message)]
    Refused(RequestError),
    /// The program ended before it answered.
    #[error("the engine stopped during its start ({status}): {log}")]
    EngineExited {
        /// How the process ended.
        status: ExitStatus,
        /// The last lines of its log.
        log: String,
    },
    /// No engine answered in time. An engine that has its highest number of clients also closes each
    /// new connection without an answer.
    #[error("no engine accepted the client in {0:?}")]
    TimedOut(Duration),
    /// The engine sent a message that breaks the contract. The value is the broken rule.
    #[error("the engine sent an invalid message: {0}")]
    InvalidMessage(&'static str),
    /// The file with the management secret has other content.
    #[error("{path:?} does not have a secret")]
    InvalidSecret {
        /// The file.
        path: PathBuf,
        /// The rule that the content breaks. It does not repeat the content.
        source: InvalidSecretError,
    },
    /// The operating system refused an action.
    #[error("cannot {action} {path:?}")]
    Io {
        /// The action.
        action: &'static str,
        /// The path of the action.
        path: PathBuf,
        /// The error from the operating system.
        source: io::Error,
    },
}

/// The reason that one attempt failed.
#[derive(Debug)]
enum Failure {
    /// Nobody listens.
    Absent,
    /// The engine closed the connection or has no free place. A later attempt can succeed.
    Again,
    /// A later attempt would fail in the same way.
    Final(ConnectError),
}

// Lets the `?` operator end all attempts with a `ConnectError`.
impl From<ConnectError> for Failure {
    fn from(error: ConnectError) -> Self {
        Self::Final(error)
    }
}

/// Builds a function that describes a failed action on a path.
fn failed(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> ConnectError {
    let path = path.to_owned();
    move |source| ConnectError::Io {
        action,
        path,
        source,
    }
}

impl Client {
    /// Connects to the engine of these directories, and starts it if it does not run.
    ///
    /// `program` is the absolute path of the `overclock` executable. Many processes can call this at
    /// the same time, and all of them reach the same engine. The engine does not stop with the
    /// client that started it.
    ///
    /// `limit` covers everything. Give at least 15 seconds, because a new engine waits up to 10
    /// seconds for an old one to finish.
    ///
    /// # Errors
    ///
    /// Returns an error when no engine accepts the client, with the end of `engine.log` if a new
    /// engine could not start.
    pub async fn connect_or_launch(
        directories: &Directories,
        program: &Path,
        credential: &Credential,
        limit: Duration,
    ) -> Result<Self, ConnectError> {
        if !program.is_absolute() {
            return Err(ConnectError::RelativeProgram(program.to_owned()));
        }
        // This also makes sure that no other user can replace the socket or read the secret.
        directories.create()?;
        timeout(limit, connect(directories, program, credential))
            .await
            .unwrap_or(Err(ConnectError::TimedOut(limit)))
    }
}

/// Repeats the attempts until one succeeds or no later one can.
async fn connect(
    directories: &Directories,
    program: &Path,
    credential: &Credential,
) -> Result<Client, ConnectError> {
    // Only the holder of this lock starts an engine. It stays locked until this function returns, so
    // the other clients wait for that engine.
    let mut startup_lock = None;
    let mut launched: Option<LaunchedEngine> = None;
    loop {
        // This must come before the attempt. An engine that is gone now can be the one that lost
        // against another engine, and then the attempt reaches that one.
        let exited = launched.as_ref().and_then(LaunchedEngine::exit_status);
        match attempt(directories, credential, effective_uid()).await {
            Ok(client) => return Ok(client),
            Err(Failure::Final(error)) => return Err(error),
            // An engine that answered and then stops needs a new one, and is not a failed start.
            Err(Failure::Again) => launched = None,
            Err(Failure::Absent) if startup_lock.is_none() => {
                let path = directories.startup_lock();
                startup_lock = LockFile::try_acquire(&path).map_err(failed("lock", &path))?;
                if startup_lock.is_some() {
                    // The last holder can have started an engine after the attempt.
                    continue;
                }
            }
            Err(Failure::Absent) if launched.is_none() => {
                let start = LaunchedEngine::launch(program, directories);
                launched = Some(start.map_err(failed("start", program))?);
            }
            Err(Failure::Absent) => {
                if let Some(status) = exited {
                    let log = log_tail(directories);
                    return Err(ConnectError::EngineExited { status, log });
                }
            }
        }
        sleep(POLL).await;
    }
}

/// Connects one time and does the handshake. `owner` is the user whose engine the client trusts.
async fn attempt(
    directories: &Directories,
    credential: &Credential,
    owner: u32,
) -> Result<Client, Failure> {
    let path = directories.socket();
    let mut stream = match UnixStream::connect(&path).await {
        Ok(stream) => stream,
        Err(error) => {
            return Err(match error.kind() {
                // A socket file without a listener stays after a crash. The next engine removes it.
                ErrorKind::NotFound | ErrorKind::ConnectionRefused => Failure::Absent,
                // Too many clients wait for the engine to accept them.
                ErrorKind::WouldBlock => Failure::Again,
                _ => failed("connect to", &path)(error).into(),
            });
        }
    };
    // The operating system gives the user ID, so the peer cannot select it.
    let peer = stream.peer_cred().map_err(failed("identify", &path))?;
    if peer.uid() != owner {
        return Err(ConnectError::ForeignEngine(path).into());
    }

    let ours = Capabilities {
        version: VERSION,
        // This version has no optional part.
        features: BTreeSet::new(),
    };
    let hello = match ask(&mut stream, "hello", Operation::Hello(ours.clone())).await? {
        OperationResult::Hello(hello) => hello,
        _ => return Err(ConnectError::InvalidMessage("wrong_result").into()),
    };
    ours.negotiate(&hello.capabilities)
        .map_err(|_| ConnectError::Incompatible)?;

    let authenticate = match credential {
        // The engine writes the file before it listens. After the connect, the file therefore has the
        // secret of this engine, or of a newer one when this engine is already gone.
        Credential::Management => Authenticate {
            secret: read_secret(&directories.management_secret())?,
            grant_id: None,
        },
        Credential::Grant { grant_id, secret } => Authenticate {
            secret: secret.clone(),
            grant_id: Some(grant_id.clone()),
        },
    };
    let authenticate = Operation::Authenticate(authenticate);
    match ask(&mut stream, "authenticate", authenticate).await? {
        OperationResult::Authenticate => Ok(Client::new(stream, hello.engine_instance_id)),
        _ => Err(ConnectError::InvalidMessage("wrong_result").into()),
    }
}

/// Reads the management secret.
fn read_secret(path: &Path) -> Result<Secret, ConnectError> {
    let text = fs::read_to_string(path).map_err(failed("read", path))?;
    Secret::new(text).map_err(|source| ConnectError::InvalidSecret {
        path: path.to_owned(),
        source,
    })
}

/// Sends one step of the handshake and waits for its result.
async fn ask(
    stream: &mut UnixStream,
    request_id: &str,
    operation: Operation,
) -> Result<OperationResult, Failure> {
    let request = RequestEnvelope {
        request_id: RequestId::new(request_id).expect("the name of a step is a valid ID"),
        // The engine has its own limit for the handshake.
        timeout_ms: TimeoutMillis::MAX,
        operation,
    };
    let payload = encode(&request).expect("a request has a JSON form");
    write_frame(stream, &payload).await.map_err(broken)?;
    // An engine that stops closes the stream without an answer.
    let payload = read_frame(stream).await.map_err(broken)?;
    let payload = payload.ok_or(Failure::Again)?;

    let response = decode::<ResponseEnvelope>(&payload).map_err(|error| match error.reason {
        DecodeFailure::UnsupportedMajor(_) => ConnectError::Incompatible,
        reason => ConnectError::InvalidMessage(reason.category()),
    })?;
    match response.outcome {
        Outcome::Result(result) => Ok(result),
        Outcome::Error(error) if error.code == ErrorCode::IncompatibleVersion => {
            Err(ConnectError::Incompatible.into())
        }
        Outcome::Error(error) => Err(ConnectError::Refused(error).into()),
    }
}

/// Tells an engine that left from a peer that breaks the contract.
fn broken(error: FrameError) -> Failure {
    match error {
        // The stream of a local socket fails only when the other end is gone.
        FrameError::Truncated | FrameError::Io(_) => Failure::Again,
        FrameError::Empty | FrameError::TooLarge(_) => {
            ConnectError::InvalidMessage("invalid_frame").into()
        }
    }
}

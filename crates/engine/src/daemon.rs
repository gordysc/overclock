//! The daemon: one engine for each user, which clients reach through a private socket.

pub mod access;
mod activity;
mod connection;
mod endpoint;
pub mod jobs;
pub mod registry;
pub mod requests;
mod session;
#[cfg(test)]
mod tests;
pub mod topics;

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use overclock_protocol::client;
use overclock_protocol::endpoint::{Directories, DirectoryError, LockFile, effective_uid};
use overclock_protocol::ids::{EngineInstanceId, Secret};
use overclock_protocol::version::Capabilities;
use tokio::net::UnixStream;
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until};

use self::access::{Credentials, Grants, NoGrants};
use self::activity::Activity;
use self::connection::Context;
use self::endpoint::Endpoint;
use self::jobs::Jobs;
use self::registry::Topics;
use crate::evidence::DataDirectory;

/// The time without activity after which the engine exits.
const IDLE_LIMIT: Duration = Duration::from_secs(120);
/// The most clients at one time, with the ones that did not authenticate yet.
const MAX_CONNECTIONS: usize = 32;
/// The time that a new engine waits for the previous one to finish.
const ENGINE_LOCK_LIMIT: Duration = Duration::from_secs(10);
/// The time that a new engine waits for the data directory. After a crash, the operating system
/// releases the two locks one after the other.
const WRITER_LOCK_LIMIT: Duration = Duration::from_secs(1);
/// The time that jobs have to finish when the engine stops. With the close of the connections it must
/// stay well below [`ENGINE_LOCK_LIMIT`], or a new engine stops waiting too early.
const JOB_LIMIT: Duration = Duration::from_secs(5);
/// The time between two attempts to take a lock.
const LOCK_POLL: Duration = Duration::from_millis(50);
/// The pause after a failed accept. Without it, a lack of file descriptors causes a busy loop.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// The reason that the engine did not start.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// A directory is not private or not usable.
    #[error(transparent)]
    Directory(#[from] DirectoryError),
    /// A different engine uses the same runtime directory.
    #[error("another engine already uses {0:?}")]
    EngineRunning(PathBuf),
    /// A different engine writes to the same data directory.
    #[error("another engine already writes to {0:?}")]
    DataInUse(PathBuf),
    /// The path of the socket has a file that the engine did not make.
    #[error("{0:?} is not a socket of this user. Remove it to start the engine")]
    NotOurSocket(PathBuf),
    /// The operating system refused an action.
    #[error("cannot {action}")]
    Io {
        /// The action and its path.
        action: String,
        /// The error from the operating system.
        source: io::Error,
    },
}

impl StartError {
    /// Describes a failed action on a path.
    fn io(action: &str, path: &Path, source: io::Error) -> Self {
        let action = format!("{action} {path:?}");
        Self::Io { action, source }
    }
}

/// The reason that a running engine stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopReason {
    /// The process got a signal.
    Requested,
    /// No client used the engine for [`IDLE_LIMIT`].
    Idle,
}

/// Runs the engine of these directories until it is idle or gets SIGTERM or SIGINT.
///
/// # Errors
///
/// Returns an error when the engine cannot start, for example because another one runs.
pub async fn run(directories: &Directories) -> Result<(), StartError> {
    let handler = |kind| {
        signal(kind).map_err(|source| StartError::Io {
            action: "handle signals".to_owned(),
            source,
        })
    };
    let mut terminate = handler(SignalKind::terminate())?;
    let mut interrupt = handler(SignalKind::interrupt())?;
    let stop = async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    };
    // `select!` needs a future that stays at one place in memory, because it polls it many times.
    tokio::pin!(stop);

    // A start can wait for a lock. A signal ends it there, before the engine has a socket.
    let daemon = tokio::select! {
        daemon = Daemon::start(directories, Box::new(NoGrants), product_topics(), effective_uid()) => daemon?,
        () = &mut stop => return Ok(()),
    };
    daemon.serve(stop).await;
    Ok(())
}

/// Returns the topics of the product. A new topic is registered here.
fn product_topics() -> Topics {
    Topics::default()
}

/// An engine that holds its locks and listens.
///
/// Fields drop from top to bottom, and the order matters. The socket goes first, while the lock
/// still keeps a new engine away. The engine lock goes last.
struct Daemon {
    /// The socket.
    endpoint: Endpoint,
    /// What the connections share.
    context: Arc<Context>,
    /// The user whose processes can connect.
    owner: u32,
    /// The permission to write evidence. The store will take it.
    _data: DataDirectory,
    /// Protects the runtime directory.
    _engine_lock: LockFile,
}

impl Daemon {
    /// Takes the locks and opens the socket.
    ///
    /// The product passes its own user ID as `owner`. Tests pass a different one to act as a
    /// foreign client.
    async fn start(
        directories: &Directories,
        grants: Box<dyn Grants>,
        topics: Topics,
        owner: u32,
    ) -> Result<Self, StartError> {
        directories.create()?;

        let path = directories.engine_lock();
        let acquire = || LockFile::try_acquire(&path);
        let engine_lock = retry(ENGINE_LOCK_LIMIT, acquire)
            .await
            .map_err(|source| StartError::io("lock", &path, source))?
            .ok_or_else(|| StartError::EngineRunning(path.clone()))?;
        let path = directories.data();
        let data = retry(WRITER_LOCK_LIMIT, || DataDirectory::acquire(path))
            .await
            .map_err(|source| StartError::io("lock", path, source))?
            .ok_or_else(|| StartError::DataInUse(path.to_owned()))?;

        let secret = Secret::from_random(random_bytes()?);
        let instance_id = format!("engine_{:032x}", u128::from_le_bytes(random_bytes()?));
        let endpoint = Endpoint::open(directories, &secret, owner).await?;
        let activity = Activity::new();
        let context = Context {
            instance_id: EngineInstanceId::new(instance_id)
                .expect("the ID has only valid characters"),
            capabilities: Capabilities {
                version: client::VERSION,
                features: BTreeSet::new(),
            },
            credentials: Credentials {
                management: secret,
                grants,
            },
            jobs: Jobs::new(activity.clone()),
            activity,
            topics,
        };
        tracing::info!(engine = %context.instance_id, "the engine started");
        Ok(Self {
            endpoint,
            context: Arc::new(context),
            owner,
            _data: data,
            _engine_lock: engine_lock,
        })
    }

    /// Accepts clients until `stop` ends or the engine is idle. Then it closes everything.
    async fn serve(self, stop: impl Future<Output = ()>) -> StopReason {
        // The set owns the connection tasks. It aborts them when it is dropped.
        let mut connections = JoinSet::new();
        let reason = self.accept(stop, &mut connections).await;
        tracing::info!(?reason, "the engine stops");

        // Destructuring takes the fields apart, so that the order is visible here.
        let Self {
            endpoint,
            context,
            _data: data,
            _engine_lock: engine_lock,
            ..
        } = self;
        drop(endpoint);
        connections.shutdown().await;
        // No client is left, so no request can start a job now.
        context.jobs.stop(JOB_LIMIT).await;
        drop(data);
        drop(engine_lock);
        reason
    }

    /// Accepts clients and returns the reason to stop.
    ///
    /// This loop alone decides about an idle exit, so a new client and the exit cannot overlap.
    async fn accept(
        &self,
        stop: impl Future<Output = ()>,
        connections: &mut JoinSet<()>,
    ) -> StopReason {
        let activity = &self.context.activity;
        let mut changes = activity.changes();
        let idle = sleep(IDLE_LIMIT);
        tokio::pin!(stop, idle);
        loop {
            tokio::select! {
                // The branches run in this order when more than one is ready. A change must move the
                // deadline before the loop looks at it, and a connection that ended must leave the
                // set before the loop counts it.
                biased;
                () = &mut stop => return StopReason::Requested,
                () = changes.next() => idle.as_mut().reset(Instant::now() + IDLE_LIMIT),
                Some(ended) = connections.join_next() => {
                    if let Err(error) = ended {
                        tracing::error!(%error, "a connection failed");
                    }
                }
                accepted = self.endpoint.listener.accept() => match accepted {
                    // A stream that does not start a task is dropped here, which closes it.
                    Ok((stream, _)) if !self.is_owner(&stream) => {
                        tracing::warn!("refused a client of a different user");
                    }
                    Ok(_) if connections.len() >= MAX_CONNECTIONS => {
                        tracing::warn!("refused a client, because too many are connected");
                    }
                    Ok((stream, _)) => {
                        let context = Arc::clone(&self.context);
                        connections.spawn(connection::serve(stream, context));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "cannot accept a client");
                        sleep(ACCEPT_PAUSE).await;
                    }
                },
                () = &mut idle => {
                    if activity.close_if_idle() {
                        return StopReason::Idle;
                    }
                    // Something is active. Its end is a change, which sets the real deadline.
                    idle.as_mut().reset(Instant::now() + IDLE_LIMIT);
                }
            }
        }
    }

    /// Tells whether the process at the other end belongs to the user of this engine.
    ///
    /// The operating system gives the user ID, so the client cannot select it.
    fn is_owner(&self, stream: &UnixStream) -> bool {
        stream
            .peer_cred()
            .is_ok_and(|credentials| credentials.uid() == self.owner)
    }
}

/// Calls `attempt` until it gives a value. Returns `None` when `limit` ends first.
async fn retry<T>(
    limit: Duration,
    mut attempt: impl FnMut() -> io::Result<Option<T>>,
) -> io::Result<Option<T>> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(value) = attempt()? {
            return Ok(Some(value));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        sleep_until(deadline.min(Instant::now() + LOCK_POLL)).await;
    }
}

/// Returns random bytes from the operating system. `N` is the length, which the caller infers.
fn random_bytes<const N: usize>() -> Result<[u8; N], StartError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|error| StartError::Io {
        action: "read random bytes".to_owned(),
        source: error.into(),
    })?;
    Ok(bytes)
}

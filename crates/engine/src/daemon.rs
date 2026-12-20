//! The daemon: one engine for each user, which clients reach through a private socket.

mod endpoint;
#[cfg(test)]
mod tests;

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use overclock_protocol::endpoint::{Directories, DirectoryError, LockFile, effective_uid};
use overclock_protocol::ids::Secret;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{Instant, sleep, sleep_until};

use self::endpoint::Endpoint;
use crate::evidence::DataDirectory;

/// The time without activity after which the engine exits.
const IDLE_LIMIT: Duration = Duration::from_secs(120);
/// The time that a new engine waits for the previous one to finish.
const ENGINE_LOCK_LIMIT: Duration = Duration::from_secs(10);
/// The time that a new engine waits for the data directory. After a crash, the operating system
/// releases the two locks one after the other.
const WRITER_LOCK_LIMIT: Duration = Duration::from_secs(1);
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
        daemon = Daemon::start(directories) => daemon?,
        () = &mut stop => return Ok(()),
    };
    daemon.serve(stop).await;
    Ok(())
}

/// An engine that holds its locks and listens.
///
/// Fields drop from top to bottom, and the order matters. The socket goes first, while the lock
/// still keeps a new engine away. The engine lock goes last.
struct Daemon {
    /// The socket.
    endpoint: Endpoint,
    /// The permission to write evidence. The store will take it.
    _data: DataDirectory,
    /// Protects the runtime directory.
    _engine_lock: LockFile,
}

impl Daemon {
    /// Takes the locks and opens the socket.
    async fn start(directories: &Directories) -> Result<Self, StartError> {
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
        let endpoint = Endpoint::open(directories, &secret, effective_uid()).await?;
        tracing::info!("the engine started");
        Ok(Self {
            endpoint,
            _data: data,
            _engine_lock: engine_lock,
        })
    }

    /// Accepts clients until `stop` ends or the engine is idle. Then it closes everything.
    async fn serve(self, stop: impl Future<Output = ()>) -> StopReason {
        let reason = self.accept(stop).await;
        tracing::info!(?reason, "the engine stops");
        // `self` is dropped here, in the order of its fields.
        reason
    }

    /// Accepts clients and returns the reason to stop.
    async fn accept(&self, stop: impl Future<Output = ()>) -> StopReason {
        let idle = sleep(IDLE_LIMIT);
        tokio::pin!(stop, idle);
        loop {
            tokio::select! {
                () = &mut stop => return StopReason::Requested,
                accepted = self.endpoint.listener.accept() => match accepted {
                    // The engine has no handshake yet, so it closes each connection. A client that
                    // did not authenticate also does not keep the engine running.
                    Ok((stream, _)) => drop(stream),
                    Err(error) => {
                        tracing::warn!(%error, "cannot accept a client");
                        sleep(ACCEPT_PAUSE).await;
                    }
                },
                () = &mut idle => return StopReason::Idle,
            }
        }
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

/// Returns random bytes from the operating system.
fn random_bytes() -> Result<[u8; 32], StartError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|error| StartError::Io {
        action: "read random bytes".to_owned(),
        source: error.into(),
    })?;
    Ok(bytes)
}

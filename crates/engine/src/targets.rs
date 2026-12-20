//! Discovery and resolution of .NET processes and Aspire resources.
//!
//! A worker examines the processes. This module gives each process an opaque target ID and checks
//! every answer of the worker. The operating system can give the PID of a process that ended to a
//! new process, so a target ID names one process and never moves to another one.

// Private modules. `pub use` below makes the types that a caller needs visible at `targets::`.
mod connection;
#[cfg(test)]
mod connection_tests;
#[cfg(test)]
mod peer;
mod registry;
#[cfg(test)]
mod tests;
mod worker;

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};
use std::{fmt, io};

use overclock_protocol::ids::{TargetId, WorkspaceId};
use overclock_protocol::units::{Count, TargetGeneration};
use overclock_protocol::worker::{
    Bind, Bound, ClockAnchor, Command, DiscoveredProcess, Enumerate, Enumerated, Event, Fault,
    FaultCode, Probe, ProcessId,
};

use connection::Connection;
pub use connection::WorkerError;
use registry::Registry;
use worker::Worker;
pub use worker::{RelativeProgramError, WorkerCommand};

/// The time to list all processes. One process that hangs costs the worker two seconds.
const LIST_TIMEOUT_MS: u64 = 30_000;
/// The time to examine one process, for `inspect_pid` and for `bind`.
const EXAMINE_TIMEOUT_MS: u64 = 10_000;

// The worker contract states these limits. The decoder leaves the check to the engine.
/// The most processes in one answer.
const MAX_PROCESSES: usize = 512;
/// The longest name, in UTF-16 code units.
const MAX_NAME_UNITS: usize = 128;
/// The longest message of a probe, in printable ASCII characters.
const MAX_MESSAGE_BYTES: usize = 300;
/// The longest runtime version, in ASCII characters.
const MAX_VERSION_BYTES: usize = 64;

/// A process that a user can select.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Names this process in one workspace. Use only this value to select it.
    pub id: TargetId,
    /// Increases with each process that the engine finds. A restarted process has a higher one.
    pub generation: TargetGeneration,
    /// A name for a person. The process controls it.
    pub name: String,
    /// The process ID, for display only. The operating system can use it again.
    pub pid: ProcessId,
    /// Tells whether a worker could attach when it last examined the process.
    pub availability: Availability,
}

/// Tells whether a worker can attach to a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// The runtime answered and the worker supports it.
    Ready {
        /// The runtime version that the process reported.
        runtime_version: String,
    },
    /// The worker cannot attach now.
    Unavailable {
        /// The stable code. Programs use this field only.
        code: FaultCode,
        /// Text for a person that says what to check next.
        message: String,
    },
}

/// The result of [`Targets::discover`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    /// The processes that a user can select, in the order of the worker.
    pub targets: Vec<Target>,
    /// The number of processes that the worker found but did not list.
    pub omitted: Count,
}

/// The reason that a target operation failed.
#[derive(Debug, thiserror::Error)]
pub enum TargetError {
    /// The workspace has no target with this ID. An ID of another workspace gives the same error.
    #[error("the workspace has no such target")]
    NotFound,
    /// The process cannot be a target, or it is no longer the process of the ID.
    #[error("{message}")]
    Refused {
        /// The stable code. Programs use this field only.
        code: FaultCode,
        /// Text for a person that says what to check next.
        message: String,
    },
    /// The worker failed. The error says nothing about the target. `from` lets the `?` operator
    /// convert a [`WorkerError`] to this variant.
    #[error(transparent)]
    Worker(#[from] WorkerError),
    /// The operating system could not supply the random bytes of a new ID.
    #[error("the operating system supplied no random bytes")]
    NoRandomBytes,
}

impl From<Fault> for TargetError {
    fn from(fault: Fault) -> Self {
        Self::Refused {
            code: fault.code,
            message: fault.message,
        }
    }
}

/// Starts a worker. The tests supply a closure that gives in-memory streams.
///
/// `dyn` hides the type of the closure, so that [`Targets`] needs no type parameter. `Send` and
/// `Sync` let the tasks of the daemon share it.
type Launcher = Box<dyn Fn() -> io::Result<Worker> + Send + Sync>;

/// Finds processes, gives them target IDs and attaches workers to them.
///
/// The futures need a Tokio runtime with IO and time. A caller can drop each future at any time.
/// That also ends the worker of the operation.
pub struct Targets {
    /// Starts a worker.
    launch: Launcher,
    /// Held during a discovery, so that only one runs and an old answer never replaces a newer one.
    /// This is the Tokio mutex, because a task holds it while it waits for the worker.
    discovery: tokio::sync::Mutex<()>,
    /// The known targets. This is the standard mutex, because no task waits while it holds it.
    registry: Mutex<Registry>,
}

impl Targets {
    /// Creates an empty registry that starts its workers with `command`.
    pub fn new(command: WorkerCommand) -> Self {
        // `move` gives the closure its own `command`, so it can live as long as the registry.
        Self::with_launcher(Box::new(move || command.launch()))
    }

    /// Creates an empty registry with another source of workers.
    fn with_launcher(launch: Launcher) -> Self {
        Self {
            launch,
            discovery: tokio::sync::Mutex::new(()),
            registry: Mutex::new(Registry::default()),
        }
    }

    /// Finds the .NET processes of the current user and gives each one a target ID.
    ///
    /// A process that the workspace already knows keeps its ID and generation. A second discovery
    /// waits until the first one ends.
    ///
    /// # Errors
    ///
    /// Returns [`TargetError::Worker`] when the worker fails, and [`TargetError::Refused`] when it
    /// reports a fault.
    ///
    /// # Panics
    ///
    /// Panics when another thread panicked while it changed the registry.
    pub async fn discover(&self, workspace: &WorkspaceId) -> Result<Discovery, TargetError> {
        // The name keeps the guard alive until the end of the function. `let _ =` would drop it now.
        let _guard = self.discovery.lock().await;
        let found = self.enumerate(None).await?;
        let mut registry = self.registry();
        let targets = found
            .processes
            .into_iter()
            .map(|process| registry.observe(workspace, process))
            // `collect` stops at the first error, because the result type is a `Result`.
            .collect::<Result<_, _>>()?;
        Ok(Discovery {
            targets,
            omitted: found.omitted,
        })
    }

    /// Gives a target ID to the process that a user named by its PID.
    ///
    /// The worker does the same checks as for [`discover`](Self::discover).
    ///
    /// # Errors
    ///
    /// Returns [`TargetError::Refused`] when the process does not exist, belongs to another user or
    /// belongs to Overclock. Returns [`TargetError::Worker`] when the worker fails.
    ///
    /// # Panics
    ///
    /// Panics when another thread panicked while it changed the registry.
    pub async fn inspect_pid(
        &self,
        workspace: &WorkspaceId,
        pid: ProcessId,
    ) -> Result<Target, TargetError> {
        let _guard = self.discovery.lock().await;
        let found = self.enumerate(Some(pid)).await?;
        // The conversion to an array of one succeeds only for a list with exactly one entry.
        let [process] = <[DiscoveredProcess; 1]>::try_from(found.processes)
            .ok()
            .filter(|[process]| process.process.pid == pid)
            .ok_or(WorkerError::Protocol("the answer is not the one process"))?;
        self.registry().observe(workspace, process)
    }

    /// Attaches a new worker to the process of a target.
    ///
    /// The worker compares the identity of the live process with that of the target before it opens
    /// a connection and again after it. A process that replaced the target never gets a worker.
    ///
    /// # Errors
    ///
    /// Returns [`TargetError::NotFound`] when the workspace does not have the ID. Returns
    /// [`TargetError::Refused`] when the process ended or the worker cannot attach to it. The code
    /// `target_exited` is final: the ID never works again. Returns [`TargetError::Worker`] when the
    /// worker fails.
    ///
    /// # Panics
    ///
    /// Panics when another thread panicked while it changed the registry.
    pub async fn bind(
        &self,
        workspace: &WorkspaceId,
        target_id: &TargetId,
    ) -> Result<BoundWorker, TargetError> {
        // The guard is a temporary value, so the lock ends with this statement.
        let bind = self.registry().resolve(workspace, target_id)?;
        let connection = self.connect().await?;
        // The command takes ownership of its content, and the check below needs it again.
        let command = Command::Bind(bind.clone());
        let (connection, event) = connection.request(command, EXAMINE_TIMEOUT_MS).await?;
        match self.accept(workspace, &bind, event) {
            Ok(bound) => Ok(BoundWorker { bound, connection }),
            Err(error) => {
                connection.close().await;
                Err(error)
            }
        }
    }

    /// Checks the answer to `bind` and stores what it says about the target.
    fn accept(
        &self,
        workspace: &WorkspaceId,
        bind: &Bind,
        event: Event,
    ) -> Result<Bound, TargetError> {
        match event {
            // The connection already checked the generation.
            Event::Bound(bound) => {
                let same_cookie = bind
                    .runtime_cookie
                    .as_ref()
                    .is_none_or(|known| *known == bound.runtime_cookie);
                if bound.target_id != bind.target_id || !same_cookie {
                    let rule = "the worker attached to another target";
                    return Err(WorkerError::Protocol(rule).into());
                }
                check_version(&bound.runtime_version)?;
                self.registry()
                    .confirm(workspace, &bind.target_id, &bound.runtime_cookie)?;
                Ok(bound)
            }
            Event::Fault(fault) => {
                if fault.code == FaultCode::TargetExited {
                    self.registry().retire(&bind.target_id);
                }
                Err(fault.into())
            }
            _ => Err(WorkerError::Protocol("the event does not answer bind").into()),
        }
    }

    /// Asks a new worker for all processes, or for the one with `pid`, and ends the worker.
    async fn enumerate(&self, pid: Option<ProcessId>) -> Result<Enumerated, TargetError> {
        let connection = self.connect().await?;
        let command = Command::Enumerate(Enumerate { pid });
        let timeout = pid.map_or(LIST_TIMEOUT_MS, |_| EXAMINE_TIMEOUT_MS);
        let (connection, event) = connection.request(command, timeout).await?;
        connection.close().await;
        match event {
            Event::Enumerated(found) => {
                check_list(&found.processes)?;
                Ok(found)
            }
            Event::Fault(fault) => Err(fault.into()),
            _ => Err(WorkerError::Protocol("the event does not answer enumerate").into()),
        }
    }

    /// Starts a worker and negotiates the protocol.
    async fn connect(&self) -> Result<Connection, WorkerError> {
        // The field holds a closure, so the call needs parentheses around the field.
        let worker = (self.launch)().map_err(WorkerError::Launch)?;
        Connection::open(worker).await
    }

    /// Locks the registry.
    fn registry(&self) -> MutexGuard<'_, Registry> {
        // The lock is poisoned when a thread panicked while it held it.
        self.registry.lock().expect("the registry lock is poisoned")
    }
}

/// A worker that is attached to one target. Dropping it ends the worker and not the target.
pub struct BoundWorker {
    /// The checked answer of the worker.
    bound: Bound,
    /// The open connection. Sessions will use it.
    connection: Connection,
}

// Written by hand, because the derived form would show the runtime cookie.
impl fmt::Debug for BoundWorker {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BoundWorker")
            .field("target_id", self.target_id())
            .field("generation", &self.generation())
            .finish_non_exhaustive()
    }
}

impl BoundWorker {
    /// Returns the target that the worker is attached to.
    pub fn target_id(&self) -> &TargetId {
        &self.bound.target_id
    }

    /// Returns the generation that each message about the target carries.
    pub fn generation(&self) -> TargetGeneration {
        self.bound.generation
    }

    /// Returns the runtime version that the process reported.
    pub fn runtime_version(&self) -> &str {
        &self.bound.runtime_version
    }

    /// Returns the clocks when the worker attached.
    pub fn anchor(&self) -> ClockAnchor {
        self.bound.anchor
    }

    /// Ends the worker and waits until the operating system released it. The target continues.
    pub async fn close(self) {
        self.connection.close().await;
    }
}

/// Checks the limits of a list of processes before the registry sees an entry.
fn check_list(processes: &[DiscoveredProcess]) -> Result<(), WorkerError> {
    if processes.len() > MAX_PROCESSES {
        return Err(WorkerError::Protocol("the list has too many processes"));
    }
    // Two live processes never share a PID, so a repeated one shows that the list is wrong.
    let mut pids = HashSet::new();
    for found in processes {
        // `insert` returns false when the set already has the value.
        if !pids.insert(found.process.pid) {
            return Err(WorkerError::Protocol("the list repeats a process"));
        }
        // The target controls the name, so a control character could change the screen of a reader.
        if found.name.encode_utf16().count() > MAX_NAME_UNITS
            || found.name.contains(char::is_control)
        {
            return Err(WorkerError::Protocol("a process name is not valid"));
        }
        match &found.probe {
            Probe::Ready {
                runtime_version, ..
            } => check_version(runtime_version)?,
            Probe::Unavailable { message, .. } => {
                let printable = message.bytes().all(|byte| matches!(byte, b' '..=b'~'));
                if message.len() > MAX_MESSAGE_BYTES || !printable {
                    return Err(WorkerError::Protocol("a probe message is not valid"));
                }
            }
        }
    }
    Ok(())
}

/// Checks a runtime version. The target controls this text too.
fn check_version(version: &str) -> Result<(), WorkerError> {
    let valid = version
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'));
    if version.len() > MAX_VERSION_BYTES || !valid {
        return Err(WorkerError::Protocol("a runtime version is not valid"));
    }
    Ok(())
}

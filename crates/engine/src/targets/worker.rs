//! Starts and ends the worker process.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use std::{env, io};

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::{Child, Command};
use tokio::task::JoinSet;
use tokio::time::timeout;

/// The time to wait for a killed process. A process that the kernel blocks can take longer.
const REAP_TIMEOUT: Duration = Duration::from_secs(2);

/// The prefixes of the settings that the .NET runtime reads.
const RUNTIME_PREFIXES: [&str; 3] = ["dotnet_", "complus_", "coreclr_"];

/// The settings, without their prefix, that let other code or tools into a runtime.
const RUNTIME_HOOKS: [&str; 6] = [
    "defaultdiagnosticportsuspend",
    "diagnosticports",
    "enablediagnostics",
    "enableeventpipe",
    "enable_profiling",
    "startup_hooks",
];

/// The program of a worker does not have an absolute path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the path of the worker program must be absolute")]
pub struct RelativeProgramError;

/// The program and the arguments that start a worker.
#[derive(Debug, Clone)]
pub struct WorkerCommand {
    /// The absolute path of the program.
    program: PathBuf,
    /// The arguments. No shell reads them.
    args: Vec<OsString>,
}

impl WorkerCommand {
    /// Checks and stores the command.
    ///
    /// # Errors
    ///
    /// Returns an error when `program` is not absolute. The system would then search `PATH`, where
    /// another program can have the same name.
    pub fn new(program: PathBuf, args: Vec<OsString>) -> Result<Self, RelativeProgramError> {
        if program.is_absolute() {
            Ok(Self { program, args })
        } else {
            Err(RelativeProgramError)
        }
    }

    /// Starts a worker with the environment of this process.
    ///
    /// # Errors
    ///
    /// Returns the error of the operating system when the program cannot start.
    pub(super) fn launch(&self) -> io::Result<Worker> {
        self.launch_in(env::vars_os())
    }

    /// Starts a worker with the safe part of `environment`.
    pub(super) fn launch_in(
        &self,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> io::Result<Worker> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .env_clear()
            .envs(environment.into_iter().filter(|(name, _)| !is_hook(name)))
            // A worker without a diagnostics endpoint never appears as a target.
            .env("DOTNET_EnableDiagnostics", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Covers each path that drops the worker, for example a caller that drops its future.
            .kill_on_drop(true)
            .spawn()?;

        // `take` moves each pipe out of the child and leaves `None`.
        let input = child.stdin.take().expect("the input is a pipe");
        let output = child.stdout.take().expect("the output is a pipe");
        let mut errors = child.stderr.take().expect("the errors are a pipe");
        let mut drain = JoinSet::new();
        // A full pipe would block the worker. The text can hold data of the target, so nothing
        // keeps it. `copy` uses one small buffer for any amount of text.
        drain.spawn(async move { tokio::io::copy(&mut errors, &mut tokio::io::sink()).await });
        Ok(Worker {
            input: Box::new(input),
            output: Box::new(output),
            process: Some(WorkerProcess {
                child,
                _drain: drain,
            }),
        })
    }
}

/// Returns true for a variable that lets other code or tools into the runtime of the worker.
fn is_hook(name: &OsStr) -> bool {
    // A name that is not UTF-8 cannot be equal to one of the ASCII names.
    let Some(name) = name.to_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    RUNTIME_PREFIXES
        .iter()
        .filter_map(|prefix| name.strip_prefix(prefix))
        // `profiler` also has forms such as `profiler_path_64`.
        .any(|setting| RUNTIME_HOOKS.contains(&setting) || setting.starts_with("profiler"))
}

/// A running worker and its pipes. Dropping it kills the process.
pub(super) struct Worker {
    /// The commands to the worker. `Box<dyn ...>` lets a test use a stream in memory.
    pub(super) input: Box<dyn AsyncWrite + Send + Sync + Unpin>,
    /// The events from the worker.
    pub(super) output: Box<dyn AsyncRead + Send + Sync + Unpin>,
    /// The process. A test without a process has `None`.
    pub(super) process: Option<WorkerProcess>,
}

/// The process of a worker.
pub(super) struct WorkerProcess {
    /// The process. The system cannot use its PID again before this handle waits for it, so a kill
    /// always reaches the worker.
    pub(super) child: Child,
    /// The task that empties the stderr of the worker. Dropping the set stops the task.
    _drain: JoinSet<io::Result<u64>>,
}

impl Worker {
    /// Kills the process and waits until the operating system released it.
    pub(super) async fn kill(self) {
        if let Some(mut process) = self.process {
            // An error means that the process already ended. If the wait is too long, Tokio
            // continues it in the background after the drop.
            let _ = timeout(REAP_TIMEOUT, process.child.kill()).await;
        }
    }
}

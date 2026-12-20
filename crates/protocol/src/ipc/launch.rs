//! Starts the engine as a process of its own.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;

use crate::endpoint::Directories;

/// The most bytes of the log that an error repeats.
const LOG_TAIL: u64 = 4096;

/// An engine that this process started. Dropping the value does not stop the engine.
#[derive(Debug)]
pub(super) struct LaunchedEngine(Arc<OnceLock<ExitStatus>>);

impl LaunchedEngine {
    /// Runs `<program> daemon` for these directories.
    ///
    /// The caller must hold the startup lock, because the function empties the log.
    pub(super) fn launch(program: &Path, directories: &Directories) -> io::Result<Self> {
        // An earlier engine can still write its last lines. With `append`, each writer uses the real
        // end of the file.
        let log = File::options()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(directories.log())?;
        log.set_len(0)?;

        let exit = Arc::new(OnceLock::new());
        let status = Arc::clone(&exit);
        let (sender, started) = mpsc::channel::<Child>();
        // Without a `wait`, the engine stays in the process table after its exit. A thread does not
        // depend on the async runtime of the client, which can end first. It starts before the
        // engine, because a failure after that would leave an engine that nobody waits for.
        thread::Builder::new()
            .name("engine-reaper".to_owned())
            .spawn(move || {
                // Without an engine, `recv` fails when the function returns, and the thread ends.
                if let Ok(mut engine) = started.recv()
                    && let Ok(exited) = engine.wait()
                {
                    // This is the only `set`, so it cannot fail.
                    let _ = status.set(exited);
                }
            })?;

        let engine = Command::new(program)
            .args(["daemon", "--runtime-dir"])
            .arg(directories.runtime())
            .arg("--data-dir")
            .arg(directories.data())
            // The engine lives longer than the client, so it must not keep its directory in use.
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            // Ctrl+C in a terminal goes to the process group of the client. The engine gets its own.
            .process_group(0)
            .spawn()?;

        // The thread waits for this value, so it still has the receiver.
        let _ = sender.send(engine);
        Ok(Self(exit))
    }

    /// Returns the exit status if the engine ended.
    pub(super) fn exit_status(&self) -> Option<ExitStatus> {
        self.0.get().copied()
    }
}

/// Returns the end of the log, or an empty text when nobody can read it.
pub(super) fn log_tail(directories: &Directories) -> String {
    let read = || -> io::Result<String> {
        let mut log = File::open(directories.log())?;
        let length = log.metadata()?.len();
        log.seek(SeekFrom::Start(length.saturating_sub(LOG_TAIL)))?;
        let mut bytes = Vec::new();
        log.read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
    };
    read().unwrap_or_default()
}

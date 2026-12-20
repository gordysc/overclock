//! Runs the engine against the real collector and a disposable .NET workload.
//!
//! The headless CI job has no .NET, so the test is ignored by default. The CI job `Engine with
//! collector` runs it, and `docs/development.md` gives the commands. The test never lists all
//! processes, because other people's processes can run on the same machine. It examines only the PIDs
//! that it started.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use overclock_engine::targets::{Availability, TargetError, Targets, WorkerCommand};
use overclock_protocol::ids::WorkspaceId;
use overclock_protocol::worker::{FaultCode, ProcessId};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

/// The path of the workload after `dotnet build collector`.
const WORKLOAD: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/Overclock.Fixtures.Workload/bin/Debug/net11.0/Overclock.Fixtures.Workload.dll"
);
/// The time that a .NET process gets to start or to stop on a busy machine.
const PATIENCE: Duration = Duration::from_secs(30);

/// A private temporary directory for the diagnostics endpoint of a workload.
struct PrivateDirectory(PathBuf);

impl Drop for PrivateDirectory {
    /// Removes the directory. A killed runtime leaves its endpoint there.
    fn drop(&mut self) {
        // A panic in `drop` during another panic would abort the test and hide the first error.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A running `Overclock.Fixtures.Workload`. Dropping it kills the process.
struct Workload {
    /// The process. Rust drops the fields in order, so the process ends before its directory goes.
    process: Child,
    /// The input of the process. Its end stops the workload.
    input: ChildStdin,
    /// The lines that the process writes.
    lines: Lines<BufReader<ChildStdout>>,
    /// The process ID from the ready line.
    pid: ProcessId,
    /// The directory of the diagnostics endpoint.
    _directory: PrivateDirectory,
}

impl Workload {
    /// Starts a workload and waits for its ready line. `diagnostics` is the value of
    /// `DOTNET_EnableDiagnostics`.
    async fn start(diagnostics: &str) -> Self {
        // A socket path has a limit of 108 bytes, so the directory is directly under `/tmp`.
        let name = format!("overclock-engine-{}-{diagnostics}", std::process::id());
        let directory = PrivateDirectory(Path::new("/tmp").join(name));
        fs::create_dir(&directory.0).expect("a new directory");
        let mut process = Command::new("dotnet")
            .arg(WORKLOAD)
            .env("TMPDIR", &directory.0)
            .env("DOTNET_EnableDiagnostics", diagnostics)
            .env_remove("DOTNET_DiagnosticPorts")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("dotnet and a built workload");
        let input = process.stdin.take().expect("the input is a pipe");
        let output = process.stdout.take().expect("the output is a pipe");
        let mut lines = BufReader::new(output).lines();
        let ready = timeout(PATIENCE, lines.next_line()).await;
        let ready = ready.expect("a ready line in time").expect("text");
        let ready: Value = serde_json::from_str(&ready.expect("a ready line")).expect("JSON");
        let pid = ready["pid"].as_u64().expect("a PID");
        Self {
            process,
            input,
            lines,
            pid: ProcessId::new(pid).expect("a valid PID"),
            _directory: directory,
        }
    }

    /// Asks the workload to stop and checks that nothing disturbed it.
    async fn stop(mut self) {
        self.input.write_all(b"stop\n").await.expect("a workload");
        let stopped = timeout(PATIENCE, self.lines.next_line()).await;
        let stopped = stopped.expect("a stopped line in time").expect("text");
        assert!(stopped.expect("a stopped line").contains("cycles"));
        let status = timeout(PATIENCE, self.process.wait()).await;
        let status = status.expect("an exit in time").expect("a status");
        assert!(status.success(), "{status}");
    }
}

/// Returns the code of a refused target.
fn refusal<T: std::fmt::Debug>(result: Result<T, TargetError>) -> FaultCode {
    match result {
        Err(TargetError::Refused { code, .. }) => code,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// Selects, binds and loses a real process through the manual PID path.
#[tokio::test]
#[ignore = "needs .NET and a built collector in OVERCLOCK_COLLECTOR"]
async fn real_collector_binds_a_verified_process() {
    let collector = env::var_os("OVERCLOCK_COLLECTOR").expect("OVERCLOCK_COLLECTOR is set");
    let command = WorkerCommand::new(collector.into(), vec!["worker".into()]);
    let targets = Targets::new(command.expect("an absolute path"));
    let workspace = WorkspaceId::new("real-collector").expect("a valid ID");

    let workload = Workload::start("1").await;
    let pid = workload.pid;
    let target = targets.inspect_pid(&workspace, pid).await;
    let target = target.expect("a target");
    assert_eq!(target.pid, pid);
    assert_eq!(target.name, "Overclock.Fixtures.Workload");
    let Availability::Ready { runtime_version } = &target.availability else {
        panic!("expected a ready target, got {target:?}");
    };
    assert!(runtime_version.starts_with("11."), "{runtime_version}");
    let again = targets.inspect_pid(&workspace, pid).await;
    assert_eq!(again.expect("the same target"), target);

    let worker = targets.bind(&workspace, &target.id).await;
    let worker = worker.expect("a bound worker");
    assert_eq!(worker.target_id(), &target.id);
    assert_eq!(worker.generation(), target.generation);
    assert_eq!(worker.runtime_version(), runtime_version);
    worker.close().await;

    // The workload must still run and stop on its own after the worker is gone.
    workload.stop().await;
    let result = targets.bind(&workspace, &target.id).await;
    assert_eq!(refusal(result), FaultCode::TargetExited);
    let result = targets.inspect_pid(&workspace, pid).await;
    assert_eq!(refusal(result), FaultCode::TargetExited);

    let workload = Workload::start("0").await;
    let target = targets.inspect_pid(&workspace, workload.pid).await;
    let target = target.expect("a target without diagnostics");
    let Availability::Unavailable { code, message } = &target.availability else {
        panic!("expected an unavailable target, got {target:?}");
    };
    assert_eq!(code, &FaultCode::DiagnosticsDisabledOrUnavailable);
    assert!(!message.is_empty());
    let result = targets.bind(&workspace, &target.id).await;
    assert_eq!(refusal(result), FaultCode::DiagnosticsDisabledOrUnavailable);
    workload.stop().await;
}

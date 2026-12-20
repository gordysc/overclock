//! Runs small real processes for what only a process shows.
//!
//! These tests have their own binary. A new process holds a copy of every open file until it starts
//! its program, so a lock or a socket of another test in the same binary can stay in use after that
//! test closed it. The modules are private, so this binary compiles their source files again.

/// The modules of `src/targets` that a process test needs, and the tests.
#[path = "../src/targets"]
mod targets {
    mod connection;
    #[expect(dead_code, reason = "the tests in memory use the other helpers")]
    mod peer;
    mod worker;

    use std::ffi::OsString;
    use std::path::Path;
    use std::time::Duration;

    use overclock_protocol::worker::{Command, Enumerate};
    use tokio::io::AsyncReadExt;
    use tokio::time::{sleep, timeout};

    use connection::{Connection, WorkerError};
    use peer::{bytes, enumerated, envelope, frame, hello};
    use worker::{RelativeProgramError, Worker, WorkerCommand};

    /// The time that a real process gets on a busy machine.
    const PATIENCE: Duration = Duration::from_secs(30);

    /// Creates a command that runs a shell script. `$1` is `input` in a form for `printf`.
    fn shell(script: &str, input: &[u8]) -> WorkerCommand {
        // An octal escape for each byte passes a NUL byte and a percent sign.
        let escaped: String = input.iter().map(|byte| format!("\\{byte:03o}")).collect();
        let args = ["-c", script, "sh", &escaped].map(OsString::from);
        WorkerCommand::new("/bin/sh".into(), args.to_vec()).expect("an absolute path")
    }

    /// Returns whether the system still has the process. A process that nobody waited for counts.
    fn exists(pid: u32) -> bool {
        Path::new(&format!("/proc/{pid}")).exists()
    }

    /// Returns the PID of a worker.
    fn pid_of(worker: &Worker) -> u32 {
        let process = worker.process.as_ref().expect("a real process");
        process.child.id().expect("a running process")
    }

    /// No variable that lets a tool or other code into the runtime reaches the worker.
    #[tokio::test]
    async fn a_worker_starts_without_runtime_hooks() {
        let hooks = [
            "DOTNET_DiagnosticPorts",
            "DOTNET_DefaultDiagnosticPortSuspend",
            "DOTNET_STARTUP_HOOKS",
            "DOTNET_EnableEventPipe",
            "COMPlus_EnableDiagnostics",
            "COMPlus_DiagnosticPorts",
            "COMPlus_DefaultDiagnosticPortSuspend",
            "COMPlus_STARTUP_HOOKS",
            "CORECLR_ENABLE_PROFILING",
            "CORECLR_PROFILER",
            "CORECLR_PROFILER_PATH_64",
            "COMPlus_PROFILER",
            "dotnet_diagnosticports",
        ];
        let inherited = hooks
            .map(|name| (name, "bad"))
            .into_iter()
            .chain([("DOTNET_EnableDiagnostics", "1"), ("DOTNET_ROOT", "/kept")])
            .map(|(name, value)| (name.into(), value.into()));
        let command = shell("/usr/bin/env", b"");
        let mut worker = command.launch_in(inherited).expect("a worker");
        let mut text = String::new();
        let read = worker.output.read_to_string(&mut text);
        timeout(PATIENCE, read)
            .await
            .expect("in time")
            .expect("text");
        // A shell adds variables of its own, for example `PWD` and `_`.
        let mut settings: Vec<_> = text
            .lines()
            .filter(|line| line.contains("DOTNET") || line.ends_with("=bad"))
            .collect();
        settings.sort_unstable();
        assert_eq!(
            settings,
            ["DOTNET_EnableDiagnostics=0", "DOTNET_ROOT=/kept"]
        );
    }

    /// A worker that fills its stderr does not block, and the engine does not keep the text.
    #[test]
    fn a_worker_can_flood_its_stderr() {
        const FLOOD: &str = "head -c 4194304 /dev/zero >&2; printf \"$1\"; exec sleep 60";
        let answers = [hello(1), enumerated(vec![])];
        let stream: Vec<u8> = (1..)
            .zip(answers)
            .flat_map(|(number, event)| bytes(&envelope(number, event)))
            .collect();
        let command = shell(FLOOD, &stream);
        // The counter sees this thread only, and this runtime runs every task on it.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        let mut answer = None;
        let used = allocation_counter::measure(|| {
            answer = Some(runtime.block_on(async {
                let worker = command.launch().expect("a worker");
                let connection = Connection::open(worker).await?;
                let command = Command::Enumerate(Enumerate { pid: None });
                let (connection, event) = connection.request(command, 10_000).await?;
                connection.close().await;
                // The block has no signature, so the last value names the error type.
                Ok::<_, WorkerError>(event)
            }));
        });
        let answer = answer.expect("a result").expect("an answer");
        assert_eq!(answer, enumerated(vec![]));
        assert!(used.bytes_max < 1 << 20, "{used:?}");
    }

    /// The engine kills and releases a worker that ignores the end of its input.
    #[tokio::test]
    async fn a_failed_worker_is_killed_and_released() {
        let hello = bytes(&envelope(1, hello(1)));
        let stays = "printf \"$1\"; exec sleep 60";

        let worker = shell(stays, &frame(b"garbage")).launch().expect("a worker");
        let pid = pid_of(&worker);
        let error = Connection::open(worker).await.err().expect("a failure");
        assert_eq!(format!("{error:?}"), r#"Protocol("malformed_json")"#);
        assert!(!exists(pid), "after a broken answer");

        let worker = shell(stays, &hello).launch().expect("a worker");
        let pid = pid_of(&worker);
        let connection = Connection::open(worker).await.expect("a connection");
        let command = Command::Enumerate(Enumerate { pid: None });
        let error = connection.request(command, 1).await.err();
        assert!(matches!(error, Some(WorkerError::TimedOut)), "{error:?}");
        assert!(!exists(pid), "after a timeout");

        let worker = shell(stays, &hello).launch().expect("a worker");
        let pid = pid_of(&worker);
        let connection = Connection::open(worker).await.expect("a connection");
        connection.close().await;
        assert!(!exists(pid), "after the normal end");

        // A caller that drops its future drops the worker without a wait. Tokio then waits for it.
        // The worker sends one byte of the next frame, so the request stops inside a frame. After that
        // the shell does not write again. A closed pipe would end it without a kill.
        let part = [&hello[..], &[9]].concat();
        let worker = shell(stays, &part).launch().expect("a worker");
        let pid = pid_of(&worker);
        let connection = Connection::open(worker).await.expect("a connection");
        let command = Command::Enumerate(Enumerate { pid: None });
        // The rest of the frame never comes, so this timeout always drops a request that waits.
        let request = connection.request(command, 600_000);
        let cancelled = timeout(Duration::from_millis(100), request).await;
        assert!(cancelled.is_err(), "an answer without a frame");
        let released = async {
            while exists(pid) {
                sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(PATIENCE, released)
            .await
            .expect("a released process");
    }

    /// A program that cannot start or that ends at once gives an error.
    #[tokio::test]
    async fn a_worker_that_does_not_run_is_reported() {
        let relative = WorkerCommand::new("collector".into(), vec![]);
        assert_eq!(relative.err(), Some(RelativeProgramError));

        let missing = WorkerCommand::new("/nonexistent/collector".into(), vec![]);
        let launched = missing.expect("an absolute path").launch();
        let error = launched.map_err(WorkerError::Launch).err();
        let error = format!("{:?}", error.expect("a failure"));
        assert!(error.contains("NotFound"), "{error}");

        let worker = shell("exit 3", b"").launch().expect("a worker");
        let error = Connection::open(worker).await.err();
        assert!(matches!(error, Some(WorkerError::Ended)), "{error:?}");
    }
}

/// A program that cannot start gives its own error through the public interface.
#[tokio::test]
async fn a_worker_that_does_not_start_is_reported() {
    use overclock_engine::targets::{TargetError, Targets, WorkerCommand, WorkerError};
    use overclock_protocol::ids::WorkspaceId;

    let missing = WorkerCommand::new("/nonexistent/collector".into(), vec![]);
    let targets = Targets::new(missing.expect("an absolute path"));
    let workspace = WorkspaceId::new("w").expect("a valid ID");
    let result = targets.discover(&workspace).await;
    let launch = matches!(result, Err(TargetError::Worker(WorkerError::Launch(_))));
    assert!(launch, "{result:?}");
}

//! Runs `overclock daemon` as a real process.
//!
//! Each test has its own directories, so no test can reach the engine of the user.

mod launch;

use std::fs::{self, File, Permissions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use overclock_protocol::endpoint::Directories;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use tempfile::TempDir;

/// The longest time that a test waits for a condition. It is long, because a CI runner can be slow.
const DEADLINE: Duration = Duration::from_secs(60);

/// Calls `condition` until it gives a value.
///
/// # Panics
///
/// Panics when [`DEADLINE`] ends first.
fn wait_for<T>(what: &str, mut condition: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + DEADLINE;
    loop {
        if let Some(value) = condition() {
            return value;
        }
        assert!(Instant::now() < deadline, "no {what} in {DEADLINE:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// The directories of one test. When the value is dropped, they disappear with their engines.
struct Sandbox(TempDir);

impl Sandbox {
    /// Creates an empty sandbox.
    fn new() -> Self {
        Self(tempfile::tempdir().expect("a temporary directory"))
    }

    /// Returns a path in the sandbox.
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// Returns the path of the socket.
    fn socket(&self) -> PathBuf {
        self.path("run/engine.sock")
    }

    /// Returns the directories of an engine with the runtime directory `run`.
    fn directories(&self, run: &str) -> Directories {
        Directories::new(self.path(run), self.path("data")).unwrap()
    }

    /// Returns the engines that run now with a directory of this sandbox, whoever started them.
    fn engines(&self) -> Vec<Pid> {
        let root = self.0.path().as_os_str().as_bytes();
        let engine = |process: fs::DirEntry| {
            let pid = process.file_name().to_str()?.parse().ok()?;
            // The process can end at any moment. An ended one has no arguments.
            let arguments = fs::read(process.path().join("cmdline")).ok()?;
            let mut arguments = arguments.split(|byte| *byte == 0);
            let found = arguments.nth(1) == Some(b"daemon")
                && arguments.any(|argument| argument.starts_with(root));
            Pid::from_raw(pid).filter(|_| found)
        };
        let processes = fs::read_dir("/proc").expect("the list of processes");
        processes
            .filter_map(|process| engine(process.ok()?))
            .collect()
    }

    /// Starts an engine with the runtime directory `run` and the data directory `data`.
    fn spawn(&self, run: &str) -> Engine {
        // The shell sets the weakest umask and then becomes the engine, so each test also proves
        // that the umask has no effect.
        let mut command = Command::new("sh");
        command
            .args(["-c", r#"umask 0; exec "$0" "$@""#])
            .arg(env!("CARGO_BIN_EXE_overclock"))
            .args(["daemon", "--runtime-dir"])
            .arg(self.path(run))
            .arg("--data-dir")
            .arg(self.path("data"));
        let log = self.path(&format!("{run}.log"));
        let child = command
            .stdin(Stdio::null())
            .stderr(File::create(&log).expect("a log file"))
            .spawn()
            .expect("the engine should start");
        Engine { child, log }
    }

    /// Starts an engine and waits until it accepts clients.
    fn start(&self) -> Engine {
        let mut engine = self.spawn("run");
        wait_for("running engine", || {
            let exit = engine.child.try_wait().unwrap();
            assert!(exit.is_none(), "{exit:?}: {}", engine.log());
            self.connect()
        });
        engine
    }

    /// Connects to the engine, or returns `None` when nothing listens.
    fn connect(&self) -> Option<UnixStream> {
        let stream = UnixStream::connect(self.socket()).ok()?;
        stream.set_read_timeout(Some(DEADLINE)).unwrap();
        Some(stream)
    }
}

// A client starts an engine that lives longer than the client. `Drop` also runs when a test panics,
// so no engine stays behind. The system process that adopted the engine removes its last trace.
impl Drop for Sandbox {
    fn drop(&mut self) {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let engines = self.engines();
            if engines.is_empty() || Instant::now() >= deadline {
                return;
            }
            for engine in engines {
                // This fails when the engine already ended.
                let _ = kill_process(engine, Signal::KILL);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

/// An engine process that a test started.
struct Engine {
    /// The process.
    child: Child,
    /// The file with its standard error.
    log: PathBuf,
}

impl Engine {
    /// Returns everything that the engine wrote to standard error.
    fn log(&self) -> String {
        fs::read_to_string(&self.log).expect("the log must be text")
    }

    /// Waits until the process ends.
    fn exit(&mut self) -> ExitStatus {
        wait_for("exit of the engine", || self.child.try_wait().unwrap())
    }

    /// Asks the process to stop, and waits for it.
    fn terminate(&mut self) -> ExitStatus {
        let pid = Pid::from_child(&self.child);
        kill_process(pid, Signal::TERM).expect("the engine must run");
        self.exit()
    }
}

// `Drop` also runs when a test panics, so no engine stays behind.
impl Drop for Engine {
    fn drop(&mut self) {
        // Both fail when the process already ended.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Sends one request and returns the response, or `None` when the engine closed the connection.
fn ask(stream: &mut UnixStream, operation: &Value) -> Option<Value> {
    let request = json!({
        "schema": "client",
        "major": 1,
        "request_id": "r-1",
        "timeout_ms": 1000,
        "operation": operation,
    });
    let payload = request.to_string();
    let length = u32::try_from(payload.len()).unwrap().to_le_bytes();
    let frame = [&length[..], payload.as_bytes()].concat();
    stream.write_all(&frame).unwrap();
    receive(stream)
}

/// Receives one payload, or `None` when the engine closed the connection.
fn receive(stream: &mut UnixStream) -> Option<Value> {
    let mut length = [0; 4];
    match stream.read_exact(&mut length) {
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => return None,
        result => result.expect("a length"),
    }
    let mut payload = vec![0; u32::from_le_bytes(length) as usize];
    stream.read_exact(&mut payload).expect("a payload");
    Some(serde_json::from_slice(&payload).expect("JSON"))
}

/// Sends `hello` and returns the engine instance ID.
fn hello(stream: &mut UnixStream) -> String {
    let version = json!({ "major": 1, "minor": 0 });
    let hello = json!({ "type": "hello", "version": version, "features": [] });
    let response = ask(stream, &hello).expect("an answer");
    let id = response["result"]["engine_instance_id"].as_str();
    id.expect("an instance ID").to_owned()
}

/// Returns the request with the management credential.
fn management(secret: &str) -> Value {
    json!({ "type": "authenticate", "secret": secret })
}

/// Returns the permission bits of a file.
fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_new_engine_replaces_the_socket_of_a_killed_one() {
    let sandbox = Sandbox::new();
    let secret = || fs::read_to_string(sandbox.path("run/management.secret")).unwrap();
    let mut first = sandbox.start();
    let old_secret = secret();
    let old_id = hello(&mut sandbox.connect().unwrap());

    first.child.kill().unwrap();
    first.exit();
    assert!(sandbox.socket().exists(), "SIGKILL must leave the socket");
    assert!(sandbox.connect().is_none());

    let _second = sandbox.start();
    let mut stream = sandbox.connect().unwrap();
    assert_ne!(hello(&mut stream), old_id);
    let refused = ask(&mut stream, &management(&old_secret)).unwrap();
    assert_eq!(refused["error"]["code"], "unauthorized");

    let mut stream = sandbox.connect().unwrap();
    hello(&mut stream);
    let accepted = ask(&mut stream, &management(&secret())).unwrap();
    assert_eq!(accepted["result"]["type"], "authenticate");
}

#[test]
fn a_signal_to_stop_removes_the_socket_and_frees_the_locks() {
    let sandbox = Sandbox::new();
    for _ in 0..2 {
        let mut engine = sandbox.start();
        let mut client = sandbox.connect().unwrap();
        hello(&mut client);
        assert!(engine.terminate().success(), "{}", engine.log());
        assert_eq!(receive(&mut client), None);
        assert!(!sandbox.socket().exists());
    }
}

#[test]
fn a_second_engine_for_the_same_directory_is_refused() {
    let sandbox = Sandbox::new();
    let _first = sandbox.start();

    // One has the same runtime directory, and the other one only the same data directory.
    let mut same = sandbox.spawn("run");
    let mut other = sandbox.spawn("run2");

    for (engine, reason) in [
        (&mut same, "already uses"),
        (&mut other, "already writes to"),
    ] {
        assert_eq!(engine.exit().code(), Some(1));
        let log = engine.log();
        assert!(log.contains(reason), "{log}");
        assert_eq!(log.lines().count(), 1, "{log}");
    }
    let mut stream = sandbox.connect().expect("the first engine must still run");
    hello(&mut stream);
    assert!(!sandbox.path("run2/engine.sock").exists());
}

#[test]
fn no_other_user_can_open_a_file_of_the_engine() {
    let sandbox = Sandbox::new();
    let _engine = sandbox.start();

    for directory in ["run", "data"] {
        assert_eq!(mode(&sandbox.path(directory)), 0o700, "{directory}");
        for entry in fs::read_dir(sandbox.path(directory)).unwrap() {
            let path = entry.unwrap().path();
            assert_eq!(mode(&path), 0o600, "{}", path.display());
        }
    }
}

#[test]
fn the_engine_never_shows_a_secret() {
    let sandbox = Sandbox::new();
    let mut engine = sandbox.start();
    let secret = fs::read_to_string(sandbox.path("run/management.secret")).unwrap();
    let wrong = "0123456789abcdef".repeat(4);
    for (value, code) in [(&secret, Value::Null), (&wrong, "unauthorized".into())] {
        let mut stream = sandbox.connect().unwrap();
        hello(&mut stream);
        let response = ask(&mut stream, &management(value)).unwrap();
        assert_eq!(response["error"]["code"], code);
        assert!(!response.to_string().contains(value.as_str()));
        if code.is_null() {
            // A secret in the wrong field reaches the part that names an unknown operation.
            let misplaced = ask(&mut stream, &json!({ "type": value })).unwrap();
            assert_eq!(misplaced["error"]["code"], "unknown_operation");
            assert!(!misplaced.to_string().contains(value.as_str()));
        }
    }

    // Linux shows the arguments and the first environment of a process to its user.
    let process = format!("/proc/{}", engine.child.id());
    let mut texts = ["cmdline", "environ"]
        .map(|name| fs::read(format!("{process}/{name}")).unwrap())
        .to_vec();
    engine.terminate();
    texts.push(engine.log().into_bytes());
    for text in texts {
        let text = String::from_utf8_lossy(&text);
        assert!(!text.is_empty());
        for value in [&secret, &wrong] {
            assert!(!text.contains(value.as_str()), "{text}");
        }
    }
}

#[test]
fn an_open_directory_is_refused_with_its_path_and_the_fix() {
    let sandbox = Sandbox::new();
    let run = sandbox.path("run");
    fs::create_dir(&run).unwrap();
    fs::set_permissions(&run, Permissions::from_mode(0o755)).unwrap();

    let mut engine = sandbox.spawn("run");

    assert_eq!(engine.exit().code(), Some(1));
    let log = engine.log();
    assert!(
        log.contains(run.to_str().unwrap()) && log.contains("700"),
        "{log}"
    );
    assert_eq!(log.lines().count(), 1, "{log}");
    assert_eq!(mode(&run), 0o755);
}

#[test]
fn the_daemon_needs_two_absolute_directories_or_none() {
    let overclock = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_overclock"))
            .arg("daemon")
            .args(args)
            .output();
        output.expect("the executable should start").status.code()
    };

    assert_eq!(overclock(&["--runtime-dir", "/a"]), Some(2));
    assert_eq!(overclock(&["--data-dir", "/a"]), Some(2));
    let relative = ["--runtime-dir", "a", "--data-dir", "/b"];
    assert_eq!(overclock(&relative), Some(1));
}

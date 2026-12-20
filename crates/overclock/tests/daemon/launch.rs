//! Starts the engine from the client, as the desktop, the CLI and the MCP adapter do.

use std::collections::BTreeSet;
use std::env;
use std::io;

use overclock_protocol::client::{ErrorCode, Subscribe};
use overclock_protocol::ids::{TopicName, WorkspaceId};
use overclock_protocol::ipc::{Client, ClientError, ConnectError, Credential};
use overclock_protocol::units::TimeoutMillis;
use rustix::process::getpgid;
use tokio::runtime::Runtime;

use super::*;

/// The variable that gives a [`ClientProcess`] the path for its files.
const FILES: &str = "OVERCLOCK_TEST_CLIENT";
/// The number of clients that start together.
const CLIENTS: usize = 8;

/// Connects to the engine of these directories, and starts the built executable if necessary.
fn connect(runtime: &Runtime, directories: &Directories) -> Result<Client, ConnectError> {
    connect_with(runtime, directories, env!("CARGO_BIN_EXE_overclock"))
}

/// Connects to the engine of these directories, and starts `program` if necessary.
fn connect_with(
    runtime: &Runtime,
    directories: &Directories,
    program: &str,
) -> Result<Client, ConnectError> {
    let program = Path::new(program);
    let management = Credential::Management;
    runtime.block_on(Client::connect_or_launch(
        directories,
        program,
        &management,
        DEADLINE,
    ))
}

/// A client in a process of its own.
struct ClientProcess {
    /// The process. It runs [`client_process`] until its input closes.
    child: Child,
    /// The path of its files, without an extension.
    files: PathBuf,
}

impl ClientProcess {
    /// Starts the process. It does not connect before [`go`](Self::go).
    fn spawn(sandbox: &Sandbox, number: usize) -> Self {
        let files = sandbox.path(&format!("client{number}"));
        let log = File::create(files.with_extension("log")).unwrap();
        // The test executable also contains the code of the client process.
        let child = Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "launch::client_process"])
            .arg("--nocapture")
            .env(FILES, &files)
            .stdin(Stdio::piped())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .expect("the client process should start");
        Self { child, files }
    }

    /// Waits for a file of the process and returns its text.
    fn file(&mut self, extension: &str) -> String {
        let path = self.files.with_extension(extension);
        wait_for(extension, || {
            self.expect_running();
            fs::read_to_string(&path).ok()
        })
    }

    /// Fails when the process ended. It ends early only when it has no connection.
    fn expect_running(&mut self) {
        let exit = self.child.try_wait().unwrap();
        let log = fs::read_to_string(self.files.with_extension("log")).unwrap();
        assert!(exit.is_none(), "{exit:?}: {log}");
    }

    /// Lets the process connect.
    fn go(&mut self) {
        let input = self.child.stdin.as_mut().expect("the input is a pipe");
        input.write_all(b"!").unwrap();
    }

    /// Waits until the process is connected, and returns the ID of its engine.
    fn engine(&mut self) -> String {
        self.file("engine")
    }
}

impl Drop for ClientProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Not a test. A [`ClientProcess`] runs it.
#[test]
#[ignore = "the other tests start it as a process"]
fn client_process() {
    // Nothing happens when a person runs all ignored tests.
    let Some(files) = env::var_os(FILES).map(PathBuf::from) else {
        return;
    };
    // The rename makes the complete text visible in one step.
    let publish = |extension: &str, text: &str| {
        let temporary = files.with_extension("new");
        fs::write(&temporary, text).unwrap();
        fs::rename(temporary, files.with_extension(extension)).unwrap();
    };
    let root = files.parent().unwrap();
    let directories = Directories::new(root.join("run"), root.join("data")).unwrap();
    let runtime = Runtime::new().unwrap();
    let mut input = io::stdin();

    publish("ready", "");
    input.read_exact(&mut [0]).expect("the sign to start");
    let client = connect(&runtime, &directories).expect("a connection");
    publish("engine", client.engine().as_str());
    // The connection stays open until the test ends this process.
    let _ = input.read_to_end(&mut Vec::new());
}

/// Starts all client processes and returns when each one is ready to connect.
fn ready_clients(sandbox: &Sandbox) -> Vec<ClientProcess> {
    let spawn = |number| ClientProcess::spawn(sandbox, number);
    let mut clients: Vec<_> = (0..CLIENTS).map(spawn).collect();
    for client in &mut clients {
        client.file("ready");
    }
    clients
}

/// Waits until all clients are connected, and returns the ID of their one engine.
fn common_engine(clients: &mut [ClientProcess]) -> String {
    let ids: BTreeSet<_> = clients.iter_mut().map(ClientProcess::engine).collect();
    for client in clients {
        client.expect_running();
    }
    assert_eq!(ids.len(), 1, "{ids:?}");
    ids.into_iter().next().unwrap()
}

#[test]
fn clients_that_start_together_share_one_engine() {
    for stale in [false, true] {
        let sandbox = Sandbox::new();
        if stale {
            let mut crashed = sandbox.start();
            crashed.child.kill().unwrap();
            crashed.exit();
            assert!(sandbox.socket().exists(), "SIGKILL must leave the socket");
        }
        let mut clients = ready_clients(&sandbox);

        clients.iter_mut().for_each(ClientProcess::go);

        common_engine(&mut clients);
        let engines = sandbox.engines();
        assert_eq!(engines.len(), 1, "{engines:?}, stale: {stale}");
    }
}

#[test]
fn an_engine_started_by_hand_does_not_split_the_clients() {
    let sandbox = Sandbox::new();
    let mut clients = ready_clients(&sandbox);

    clients.iter_mut().for_each(ClientProcess::go);
    let mut by_hand = sandbox.spawn("run");

    let id = common_engine(&mut clients);
    // Both can run for some seconds. The one without the lock waits for it, and then exits. The
    // first step makes sure that the test does not look before the engine by hand exists. On a slow
    // computer it can also be gone already.
    let pid = Pid::from_child(&by_hand.child);
    wait_for("engine by hand", || {
        let ended = by_hand.child.try_wait().unwrap().is_some();
        (ended || sandbox.engines().contains(&pid)).then_some(())
    });
    wait_for("end of the engine without the lock", || {
        (sandbox.engines().len() == 1).then_some(())
    });
    for client in &mut clients {
        client.expect_running();
    }
    let runtime = Runtime::new().unwrap();
    let late = connect(&runtime, &sandbox.directories("run")).unwrap();
    assert_eq!(late.engine().as_str(), id);
}

#[test]
fn a_launched_engine_outlives_its_client_and_keeps_the_secret() {
    let sandbox = Sandbox::new();
    let mut starter = ClientProcess::spawn(&sandbox, 0);
    starter.go();
    let id = starter.engine();
    let [engine] = sandbox.engines()[..] else {
        panic!("{:?}", sandbox.engines());
    };

    // Linux shows the arguments and the first environment of a process to its user.
    let process = PathBuf::from(format!("/proc/{}", engine.as_raw_nonzero()));
    let secret = fs::read_to_string(sandbox.path("run/management.secret")).unwrap();
    let log = sandbox.path("run/engine.log");
    for path in [process.join("cmdline"), process.join("environ"), log] {
        let text = fs::read(&path).unwrap();
        let text = String::from_utf8_lossy(&text);
        assert!(!text.is_empty(), "{}", path.display());
        assert!(!text.contains(&secret), "{}", path.display());
    }
    assert_eq!(mode(&sandbox.path("run/engine.log")), 0o600);
    assert_eq!(fs::read_link(process.join("cwd")).unwrap(), Path::new("/"));
    assert_eq!(getpgid(Some(engine)).unwrap(), engine, "its own group");

    drop(starter);
    let runtime = Runtime::new().unwrap();
    let client = connect(&runtime, &sandbox.directories("run")).unwrap();
    assert_eq!(client.engine().as_str(), id);

    // The client and the engine agree about a complete request.
    let subscribe = Subscribe {
        topic: TopicName::new("unknown").unwrap(),
        workspace_id: WorkspaceId::new("w").unwrap(),
        target_id: None,
    };
    let refused = runtime
        .block_on(client.subscribe::<Value, Value>(subscribe, TimeoutMillis::MAX))
        .unwrap_err();
    assert!(
        matches!(&refused, ClientError::Refused(error) if error.code == ErrorCode::NotFound),
        "{refused:?}"
    );
}

#[test]
fn a_client_replaces_an_engine_that_stops() {
    let sandbox = Sandbox::new();
    let runtime = Runtime::new().unwrap();
    let directories = sandbox.directories("run");
    let first = connect(&runtime, &directories).unwrap();
    let [old] = sandbox.engines()[..] else {
        panic!("{:?}", sandbox.engines());
    };

    kill_process(old, Signal::TERM).unwrap();

    // The old engine can accept a client until it handles the signal.
    let second = wait_for("new engine", || {
        let client = connect(&runtime, &directories).unwrap();
        (client.engine() != first.engine()).then_some(client)
    });
    // An ended process stays in the list until its parent, which is this process, waits for it.
    let trace = PathBuf::from(format!("/proc/{}", old.as_raw_nonzero()));
    wait_for("end of the old engine", || (!trace.exists()).then_some(()));
    assert_eq!(sandbox.engines().len(), 1);
    drop(second);
}

#[test]
fn a_failed_start_gives_the_reason_of_the_engine() {
    let sandbox = Sandbox::new();
    let _owner = sandbox.start();
    let runtime = Runtime::new().unwrap();

    // The data directory already has an engine, so a second one cannot write to it.
    let failed = connect(&runtime, &sandbox.directories("run2")).unwrap_err();

    let ConnectError::EngineExited { status, log } = failed else {
        panic!("{failed:?}");
    };
    assert_eq!(status.code(), Some(1));
    assert!(log.contains("already writes to"), "{log}");
}

#[test]
fn a_program_that_cannot_run_is_an_error_at_once() {
    let sandbox = Sandbox::new();
    let runtime = Runtime::new().unwrap();
    let directories = sandbox.directories("run");

    let relative = connect_with(&runtime, &directories, "overclock").unwrap_err();
    assert!(
        matches!(relative, ConnectError::RelativeProgram(_)),
        "{relative:?}"
    );
    assert!(!sandbox.path("run").exists());

    // The second call shows that the first one released the startup lock.
    for _ in 0..2 {
        let absent = connect_with(&runtime, &directories, "/absent/overclock").unwrap_err();
        assert!(
            matches!(
                absent,
                ConnectError::Io {
                    action: "start",
                    ..
                }
            ),
            "{absent:?}"
        );
    }

    // The log of an earlier engine must not explain the failure of this one.
    fs::write(sandbox.path("run/engine.log"), "an old line").unwrap();
    let ended = connect_with(&runtime, &directories, "/bin/false").unwrap_err();
    let ConnectError::EngineExited { status, log } = ended else {
        panic!("{ended:?}");
    };
    assert_eq!((status.code(), log.as_str()), (Some(1), ""));
}

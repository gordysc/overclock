//! Tests of the engine in one process.
//!
//! Tokio pauses the clock. It moves the clock forward only when every task waits, so a limit of two
//! minutes is exact and takes no real time.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener as StdListener;

use overclock_protocol::client::{
    Authenticate, Cancel, Operation, Outcome, RequestEnvelope, ResponseEnvelope, Subscribe,
    Unsubscribe,
};
use overclock_protocol::frame::{MAX_PAYLOAD_BYTES, read_frame, write_frame};
use overclock_protocol::ids::{GrantId, RequestId, SubscriptionId, TopicName, WorkspaceId};
use overclock_protocol::message::{decode, encode};
use overclock_protocol::units::TimeoutMillis;
use overclock_protocol::version::ProtocolVersion;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::*;

mod requests;
mod topics;

/// Returns the directories of an engine below a temporary directory.
///
/// The caller must keep the first value, because its `Drop` deletes the files.
fn directories() -> (TempDir, Directories) {
    let root = tempfile::tempdir().expect("a temporary directory");
    let at = |name| root.path().join(name);
    let directories = Directories::new(at("run"), at("data")).expect("short absolute paths");
    (root, directories)
}

/// Returns the seconds on the paused clock since `start`.
fn seconds_since(start: Instant) -> f32 {
    start.elapsed().as_secs_f32().round()
}

/// Starts an engine with the test grants for the current user.
async fn start_engine(directories: &Directories) -> Result<Daemon, StartError> {
    Daemon::start(
        directories,
        Box::new(TestGrants),
        Topics::default(),
        effective_uid(),
    )
    .await
}

/// Has the grants `grant_a` and `grant_b`.
struct TestGrants;

impl Grants for TestGrants {
    fn verify(&self, grant: &GrantId, secret: &Secret) -> bool {
        match grant.as_str() {
            "grant_a" => *secret == repeated("a"),
            "grant_b" => *secret == repeated("b"),
            _ => false,
        }
    }
}

/// Returns a secret that repeats one character.
fn repeated(character: &str) -> Secret {
    Secret::new(character.repeat(64)).expect("a valid secret")
}

/// An engine that runs in a task.
struct Running {
    /// Deletes the files at the end of the test.
    _root: TempDir,
    /// The directories of the engine.
    directories: Directories,
    /// Ends when the engine stops.
    task: JoinHandle<StopReason>,
    /// Stops the engine when it is dropped, like a signal does.
    stop: oneshot::Sender<()>,
    /// The jobs of the engine.
    jobs: Jobs,
}

impl Running {
    /// Starts an engine without topics that accepts processes of the user `owner`.
    async fn new(owner: u32) -> Self {
        Self::with_topics(Topics::default(), owner).await
    }

    /// Starts an engine with these topics.
    async fn with_topics(topics: Topics, owner: u32) -> Self {
        let (root, directories) = directories();
        let daemon = Daemon::start(&directories, Box::new(TestGrants), topics, owner)
            .await
            .unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let stopped = async {
            let _ = stopped.await;
        };
        Self {
            _root: root,
            directories,
            jobs: daemon.context.jobs.clone(),
            task: tokio::spawn(daemon.serve(stopped)),
            stop,
        }
    }

    /// Connects a client that did not say anything yet.
    async fn connect(&self) -> Client {
        Client(
            UnixStream::connect(self.directories.socket())
                .await
                .unwrap(),
        )
    }

    /// Connects a client with the management credential.
    async fn authenticate(&self) -> Client {
        let mut client = self.connect().await;
        assert_eq!(client.ask(&hello(1)).await, "ok");
        assert_eq!(client.ask(&self.management()).await, "ok");
        client
    }

    /// Returns the request with the management credential.
    fn management(&self) -> Vec<u8> {
        let text = fs::read_to_string(self.directories.management_secret()).unwrap();
        authenticate(Secret::new(text).unwrap(), None)
    }

    /// Waits until the engine stops, and returns the seconds since `start`.
    async fn idle_seconds_since(self, start: Instant) -> f32 {
        assert_eq!(self.task.await.unwrap(), StopReason::Idle);
        seconds_since(start)
    }
}

/// The client end of a connection.
struct Client(UnixStream);

impl Client {
    /// Sends one payload.
    async fn send(&mut self, payload: &[u8]) {
        write_frame(&mut self.0, payload).await.unwrap();
    }

    /// Receives one payload, or `None` when the engine closed the connection.
    async fn receive(&mut self) -> Option<Vec<u8>> {
        // The system reports a reset instead of an end when the engine did not read everything.
        read_frame(&mut self.0).await.unwrap_or(None)
    }

    /// Sends a payload and returns `ok`, the error code or `closed`.
    async fn ask(&mut self, payload: &[u8]) -> String {
        self.send(payload).await;
        let Some(response) = self.receive().await else {
            return "closed".to_owned();
        };
        match decode::<ResponseEnvelope>(&response).unwrap().outcome {
            Outcome::Result(_) => "ok".to_owned(),
            Outcome::Error(error) => {
                let code = serde_json::to_value(error.code).unwrap();
                code.as_str().unwrap().to_owned()
            }
        }
    }
}

/// Encodes a request.
fn request(operation: Operation) -> Vec<u8> {
    let envelope = RequestEnvelope {
        request_id: RequestId::new("r-1").unwrap(),
        timeout_ms: TimeoutMillis::new(1000).unwrap(),
        operation,
    };
    encode(&envelope).unwrap()
}

/// Encodes a `hello` of a client with this major version.
fn hello(major: u32) -> Vec<u8> {
    request(Operation::Hello(Capabilities {
        version: ProtocolVersion { major, minor: 0 },
        features: BTreeSet::new(),
    }))
}

/// Encodes an `authenticate`.
fn authenticate(secret: Secret, grant: Option<&str>) -> Vec<u8> {
    request(Operation::Authenticate(Authenticate {
        secret,
        grant_id: grant.map(|id| GrantId::new(id).unwrap()),
    }))
}

/// Encodes a `subscribe`.
fn subscribe() -> Vec<u8> {
    request(Operation::Subscribe(Subscribe {
        topic: TopicName::new("any").unwrap(),
        workspace_id: WorkspaceId::new("w").unwrap(),
        target_id: None,
    }))
}

/// Encodes a `cancel` of a request that does not exist.
fn cancel() -> Vec<u8> {
    let request_id = RequestId::new("r-0").unwrap();
    request(Operation::Cancel(Cancel { request_id }))
}

/// Returns a payload with this header and an unknown operation. Both have a text to search for.
fn unknown_operation(major: u32) -> Vec<u8> {
    let operation = r#"{"type":"canary"}"#;
    format!(
        r#"{{"schema":"client","major":{major},"request_id":"r-1","timeout_ms":1,"operation":{operation}}}"#
    )
    .into_bytes()
}

#[tokio::test(start_paused = true)]
async fn each_broken_handshake_gets_one_error_and_ends() {
    let engine = Running::new(effective_uid()).await;
    let manage = engine.management();
    let grant = |secret, id| authenticate(repeated(secret), Some(id));
    let zero = || authenticate(repeated("0"), None);
    let management_secret = fs::read_to_string(engine.directories.management_secret()).unwrap();
    let management_as_grant =
        authenticate(Secret::new(management_secret).unwrap(), Some("grant_a"));
    let invalid_body = br#"{"schema":"client","major":1,"request_id":"r-1"}"#.to_vec();

    // The payloads and the answer to each one.
    let cases: Vec<(Vec<Vec<u8>>, &[&str])> = vec![
        (vec![subscribe()], &["unauthorized"]),
        (vec![cancel()], &["unauthorized"]),
        (vec![manage.clone()], &["invalid_request"]),
        (vec![b"not JSON".to_vec()], &["closed"]),
        (vec![invalid_body], &["invalid_request"]),
        (vec![unknown_operation(1)], &["unknown_operation"]),
        // A wrong major version in the header, and one only in the capabilities.
        (vec![unknown_operation(2)], &["incompatible_version"]),
        (vec![hello(2)], &["incompatible_version"]),
        (vec![hello(1), hello(1)], &["ok", "invalid_request"]),
        (vec![hello(1), subscribe()], &["ok", "unauthorized"]),
        (vec![hello(1), zero()], &["ok", "unauthorized"]),
        (
            vec![hello(1), grant("a", "grant_c")],
            &["ok", "unauthorized"],
        ),
        (
            vec![hello(1), grant("a", "grant_b")],
            &["ok", "unauthorized"],
        ),
        (vec![hello(1), management_as_grant], &["ok", "unauthorized"]),
        (
            vec![hello(1), authenticate(repeated("a"), None)],
            &["ok", "unauthorized"],
        ),
        (
            vec![hello(1), manage.clone(), hello(1)],
            &["ok", "ok", "invalid_request"],
        ),
        (
            vec![hello(1), manage.clone(), manage.clone()],
            &["ok", "ok", "invalid_request"],
        ),
    ];
    for (number, (payloads, answers)) in cases.into_iter().enumerate() {
        let mut client = engine.connect().await;
        for (payload, answer) in payloads.iter().zip(answers) {
            assert_eq!(client.ask(payload).await, *answer, "case {number}");
        }
        assert_eq!(client.receive().await, None, "case {number} must end");
    }

    // No case left a reason to keep the engine running.
    assert_eq!(engine.idle_seconds_since(Instant::now()).await, 120.0);
}

#[tokio::test(start_paused = true)]
async fn a_refused_credential_does_not_tell_the_reason() {
    let engine = Running::new(effective_uid()).await;
    let mut answers = Vec::new();
    for (secret, grant) in [("0", None), ("0", Some("grant_a")), ("a", Some("grant_c"))] {
        let mut client = engine.connect().await;
        client.ask(&hello(1)).await;
        client.send(&authenticate(repeated(secret), grant)).await;
        answers.push(client.receive().await.expect("an error"));
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0], answers[2]);
}

#[tokio::test(start_paused = true)]
async fn an_authenticated_client_continues_after_a_refused_request() {
    let engine = Running::new(effective_uid()).await;
    let mut agent = engine.connect().await;
    agent.ask(&hello(1)).await;
    let credential = authenticate(repeated("a"), Some("grant_a"));
    assert_eq!(agent.ask(&credential).await, "ok");

    let subscription_id = SubscriptionId::new("s-0").unwrap();
    let unsubscribe = request(Operation::Unsubscribe(Unsubscribe { subscription_id }));
    for mut client in [engine.authenticate().await, agent] {
        assert_eq!(client.ask(&subscribe()).await, "not_found");
        assert_eq!(client.ask(&unsubscribe).await, "ok");
        assert_eq!(client.ask(&cancel()).await, "ok");

        client.send(&unknown_operation(1)).await;
        let answer = String::from_utf8(client.receive().await.unwrap()).unwrap();
        assert!(answer.contains("unknown_operation"), "{answer}");
        assert!(!answer.contains("canary"), "{answer}");

        // The connection still works, until a payload has no request ID to answer.
        assert_eq!(client.ask(&cancel()).await, "ok");
        assert_eq!(client.ask(b"{}").await, "closed");
    }
}

#[tokio::test(start_paused = true)]
async fn a_client_has_five_seconds_for_the_complete_handshake() {
    let engine = Running::new(effective_uid()).await;
    let second = Duration::from_secs(1);

    // A client without a byte, one with a half frame and one with a complete first step.
    let half = [&40_u32.to_le_bytes()[..], b"{"].concat();
    for (bytes, delay) in [(&[][..], 0), (&half, 0), (&[], 4)] {
        let mut client = engine.connect().await;
        let start = Instant::now();
        client.0.write_all(bytes).await.unwrap();
        if delay > 0 {
            sleep(second * delay).await;
            assert_eq!(client.ask(&hello(1)).await, "ok");
        }
        assert_eq!(client.receive().await, None);
        assert_eq!(seconds_since(start), 5.0);
    }

    // A slow but steady client also does not get more time.
    let mut client = engine.connect().await;
    let start = Instant::now();
    client.0.write_all(&100_u32.to_le_bytes()).await.unwrap();
    while client.0.write_all(b" ").await.is_ok() {
        sleep(second).await;
    }
    assert!((5.0..=6.0).contains(&seconds_since(start)));
}

#[tokio::test(start_paused = true)]
async fn the_engine_reads_frames_in_any_split_and_refuses_large_ones() {
    let engine = Running::new(effective_uid()).await;
    let mut client = engine.connect().await;
    for payload in [hello(1), engine.management()] {
        let mut frame = Vec::new();
        write_frame(&mut frame, &payload).await.unwrap();
        for byte in frame {
            client.0.write_all(&[byte]).await.unwrap();
            // Lets the engine read this byte alone.
            tokio::task::yield_now().await;
        }
        assert!(client.receive().await.is_some());
    }

    let too_large = u32::try_from(MAX_PAYLOAD_BYTES + 1).unwrap();
    client.0.write_all(&too_large.to_le_bytes()).await.unwrap();
    assert_eq!(client.receive().await, None);
}

#[tokio::test(start_paused = true)]
async fn the_33rd_client_is_refused_until_one_leaves() {
    let engine = Running::new(effective_uid()).await;
    let mut clients = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        clients.push(engine.authenticate().await);
    }

    let mut excess = engine.connect().await;
    let start = Instant::now();
    assert_eq!(excess.receive().await, None);
    // The limit of the handshake also closes a quiet client, but only later.
    assert_eq!(seconds_since(start), 0.0);

    // The last one proves that the limit is 32 and not less.
    let mut last = clients.pop().unwrap();
    assert_eq!(last.ask(&cancel()).await, "ok");
    drop(last);
    sleep(Duration::from_millis(1)).await;
    engine.authenticate().await;
}

#[tokio::test(start_paused = true)]
async fn a_process_of_a_different_user_gets_no_answer() {
    // This process is foreign, because the engine belongs to a different user.
    let engine = Running::new(effective_uid() + 1).await;
    let mut client = engine.connect().await;
    let start = Instant::now();

    // The engine can close the connection before the write, so the result has no meaning.
    let _ = write_frame(&mut client.0, &hello(1)).await;

    assert_eq!(client.receive().await, None);
    assert_eq!(
        seconds_since(start),
        0.0,
        "the refusal must not wait for a limit"
    );
}

#[tokio::test(start_paused = true)]
async fn only_an_authenticated_client_delays_the_exit() {
    let second = Duration::from_secs(1);

    // Nobody authenticates. Clients leave after each step, and one is still there at the end.
    let engine = Running::new(effective_uid()).await;
    let start = Instant::now();
    for _ in 0..59 {
        sleep(second).await;
        drop(engine.connect().await);
        sleep(second).await;
        assert_eq!(engine.connect().await.ask(&hello(1)).await, "ok");
    }
    let _present = engine.connect().await;
    assert_eq!(engine.idle_seconds_since(start).await, 120.0);

    // A quiet client stays for longer than the limit. Then one comes back just in time.
    let engine = Running::new(effective_uid()).await;
    let mut client = engine.authenticate().await;
    sleep(second * 500).await;
    assert_eq!(client.ask(&cancel()).await, "ok");
    drop(client);
    sleep(second * 119).await;
    let client = engine.authenticate().await;
    sleep(second * 30).await;
    let start = Instant::now();
    drop(client);
    assert_eq!(engine.idle_seconds_since(start).await, 120.0);
}

#[test]
fn an_engine_that_exits_accepts_no_new_activity() {
    let activity = Activity::new();
    let guard = activity.hold().expect("an open engine");
    let second = activity.hold().expect("an open engine");
    drop(guard);
    assert!(!activity.close_if_idle(), "one guard is left");

    drop(second);
    assert!(activity.close_if_idle());
    assert!(activity.hold().is_none());
}

#[tokio::test(start_paused = true)]
async fn a_start_waits_ten_seconds_for_the_previous_engine() {
    let (_root, directories) = directories();
    directories.create().unwrap();
    let lock = || LockFile::try_acquire(&directories.engine_lock()).unwrap();

    let previous = lock().expect("a free lock");
    let start = Instant::now();
    let refused = start_engine(&directories).await;
    assert!(matches!(refused, Err(StartError::EngineRunning(_))));
    assert_eq!(seconds_since(start), 10.0);

    let finish = async {
        sleep(Duration::from_secs(9)).await;
        drop(previous);
    };
    let (daemon, ()) = tokio::join!(start_engine(&directories), finish);
    daemon.expect("the previous engine finished in time");
}

#[tokio::test(start_paused = true)]
async fn a_start_refuses_a_data_directory_with_a_writer() {
    let (root, directories) = directories();
    let _first = start_engine(&directories).await.unwrap();
    let second = Directories::new(root.path().join("run2"), directories.data()).unwrap();

    let start = Instant::now();
    let refused = start_engine(&second).await;

    assert!(matches!(refused, Err(StartError::DataInUse(_))));
    assert_eq!(seconds_since(start), 1.0);
    assert!(!second.socket().exists(), "a refused engine has no socket");
}

#[tokio::test(start_paused = true)]
async fn a_crash_at_each_step_of_the_start_is_recoverable() {
    let (_root, directories) = directories();
    let secret = directories.management_secret();
    let temporary = secret.with_extension("new");
    let target = directories.data().join("target");
    let mut secrets = Vec::new();
    for step in ["directories", "locks", "temporary secret", "secret", "bind"] {
        directories.create().unwrap();
        match step {
            "locks" => fs::write(directories.engine_lock(), "").unwrap(),
            "temporary secret" => {
                // The worst file that can be there is a link to a file with data.
                fs::write(&target, "data").unwrap();
                symlink(&target, &temporary).unwrap();
            }
            "secret" => fs::write(&temporary, "half").unwrap(),
            "bind" => drop(StdListener::bind(directories.socket()).unwrap()),
            _ => {}
        }

        let daemon = start_engine(&directories).await;

        daemon.unwrap_or_else(|error| panic!("{step}: {error}"));
        let text = fs::read_to_string(&secret).unwrap();
        Secret::new(text.as_str()).expect("a complete secret");
        assert!(
            !secrets.contains(&text),
            "{step}: each run has a new secret"
        );
        secrets.push(text);
        let mode = fs::metadata(&secret).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{step}");
        assert!(!temporary.exists(), "{step}");
    }
    assert_eq!(fs::read(&target).unwrap(), b"data");
}

#[tokio::test]
async fn a_free_engine_lock_means_that_the_socket_is_gone() {
    let (_root, directories) = directories();
    // The steps of a stop are microseconds apart, so one round can miss a wrong order.
    for round in 0..200 {
        let daemon = start_engine(&directories).await.unwrap();
        // A spawned thread can outlive this function, so it needs its own copy.
        let next = directories.clone();
        let (busy, is_busy) = std::sync::mpsc::channel();
        let next = std::thread::spawn(move || {
            loop {
                let lock = LockFile::try_acquire(&next.engine_lock()).unwrap();
                if lock.is_some() {
                    return next.socket().exists();
                }
                let _ = busy.send(());
            }
        });

        // The thread must already run, or the engine stops before it looks.
        is_busy.recv().expect("the engine has the lock");
        daemon.serve(std::future::ready(())).await;

        let has_socket = next.join().unwrap();
        assert!(
            !has_socket,
            "round {round}: a new engine can lose its socket"
        );
    }
}

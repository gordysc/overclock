//! Tests of the connection loop against an engine that the test plays itself.
//!
//! No test in this crate can start a process. For a moment, a new process has a copy of each open
//! socket, so the other end does not see that a test closed it. The paused clock then jumps to the
//! next limit, and the test of that socket fails. `crates/overclock/tests/daemon` starts processes.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;

use serde_json::json;
use tempfile::TempDir;
use tokio::net::UnixListener;

use super::*;
use crate::client::HelloResult;
use crate::ids::EngineInstanceId;
use crate::ipc::tests::Peer;

/// A program that does not exist. A test fails when the client tries to start it.
const ABSENT: &str = "/absent/overclock";
/// The limit of each call.
const LIMIT: Duration = Duration::from_secs(60);

/// Returns the directories of an engine below a temporary directory.
///
/// The caller must keep the first value, because its `Drop` deletes the files.
fn directories() -> (TempDir, Directories) {
    let root = tempfile::tempdir().unwrap();
    let directories = Directories::new(root.path().join("run"), root.path().join("data"));
    (root, directories.unwrap())
}

/// Connects with the management credential. No engine can start.
async fn connect_to(directories: &Directories) -> Result<Client, ConnectError> {
    let program = Path::new(ABSENT);
    Client::connect_or_launch(directories, program, &Credential::Management, LIMIT).await
}

/// Returns a secret that repeats one character.
fn secret(character: &str) -> Secret {
    Secret::new(character.repeat(64)).unwrap()
}

/// An engine that the test plays.
struct FakeEngine {
    /// Deletes the files at the end of the test.
    _root: TempDir,
    /// The directories of the engine.
    directories: Directories,
    /// Accepts the clients.
    listener: UnixListener,
}

impl FakeEngine {
    /// Listens with the secret `a`.
    fn new() -> Self {
        let (root, directories) = directories();
        directories.create().unwrap();
        let listener = UnixListener::bind(directories.socket()).unwrap();
        let engine = Self {
            _root: root,
            directories,
            listener,
        };
        engine.write_secret("a");
        engine
    }

    /// Replaces the secret, as a new run of the engine does.
    fn write_secret(&self, character: &str) {
        let path = self.directories.management_secret();
        fs::write(path, secret(character).expose()).unwrap();
    }

    /// Accepts one client.
    async fn accept(&self) -> Peer {
        // A client that gave up never comes. Without this limit, the test would wait forever. It is
        // longer than the limit of the client, so it cannot hide the error of the client.
        let next = timeout(LIMIT * 2, self.listener.accept()).await;
        Peer(next.expect("the client must come").unwrap().0)
    }

    /// Accepts one client and answers its `hello`.
    async fn greet(&self) -> Peer {
        let mut peer = self.accept().await;
        let request = peer.request().await;
        let Operation::Hello(capabilities) = &request.operation else {
            panic!("{request:?}");
        };
        let hello = HelloResult {
            engine_instance_id: EngineInstanceId::new("engine_1").unwrap(),
            capabilities: capabilities.clone(),
        };
        let outcome = Outcome::Result(OperationResult::Hello(hello));
        peer.answer(&request, outcome).await;
        peer
    }

    /// Fails when a client is in line.
    async fn expect_no_client(&self) {
        let next = timeout(Duration::from_secs(1), self.listener.accept()).await;
        assert!(next.is_err(), "the client must not try again");
    }
}

/// Returns an error of the engine.
fn refusal(code: ErrorCode) -> Outcome {
    Outcome::Error(RequestError {
        code,
        message: "no".to_owned(),
        retry_after_ms: None,
    })
}

#[tokio::test(start_paused = true)]
async fn a_client_tries_again_while_an_engine_stops_and_reads_the_new_secret() {
    let engine = FakeEngine::new();
    let play = async {
        // The first engine stops at once, and the second one after the `hello`.
        drop(engine.accept().await);
        drop(engine.greet().await);
        engine.write_secret("b");
        let mut peer = engine.greet().await;
        let request = peer.request().await;
        let expected = Operation::Authenticate(Authenticate {
            secret: secret("b"),
            grant_id: None,
        });
        assert_eq!(request.operation, expected);
        let accepted = Outcome::Result(OperationResult::Authenticate);
        peer.answer(&request, accepted).await;
        peer
    };

    let (client, _peer) = tokio::join!(connect_to(&engine.directories), play);

    assert_eq!(client.unwrap().engine().as_str(), "engine_1");
}

#[tokio::test(start_paused = true)]
async fn a_refused_client_does_not_try_again() {
    let engine = FakeEngine::new();

    let play = async {
        let mut peer = engine.greet().await;
        let request = peer.request().await;
        peer.answer(&request, refusal(ErrorCode::Unauthorized))
            .await;
        request.operation
    };
    let grant_id = GrantId::new("grant_a").unwrap();
    let credential = Credential::Grant {
        grant_id: grant_id.clone(),
        secret: secret("c"),
    };
    let program = Path::new(ABSENT);
    let connect = Client::connect_or_launch(&engine.directories, program, &credential, LIMIT);
    let (refused, operation) = tokio::join!(connect, play);
    let refused = refused.unwrap_err();
    assert!(
        matches!(&refused, ConnectError::Refused(error) if error.code == ErrorCode::Unauthorized),
        "{refused:?}"
    );
    // A grant has its own secret. The client must not use the management secret for it.
    let expected = Operation::Authenticate(Authenticate {
        secret: secret("c"),
        grant_id: Some(grant_id),
    });
    assert_eq!(operation, expected);
    engine.expect_no_client().await;

    // An engine with a different major version can answer in its own version.
    let same = encode(&ResponseEnvelope {
        request_id: RequestId::new("hello").unwrap(),
        outcome: refusal(ErrorCode::IncompatibleVersion),
    });
    let newer = json!({ "schema": "client", "major": 2, "request_id": "hello" });
    for answer in [same.unwrap(), newer.to_string().into_bytes()] {
        let play = async {
            let mut peer = engine.accept().await;
            peer.request().await;
            peer.send(&answer).await;
        };
        let (refused, ()) = tokio::join!(connect_to(&engine.directories), play);
        let refused = refused.unwrap_err();
        assert!(matches!(refused, ConnectError::Incompatible), "{refused:?}");
        engine.expect_no_client().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_client_sends_nothing_to_a_different_user() {
    let engine = FakeEngine::new();
    // No test can be a different user, so this one expects a different user.
    let owner = effective_uid() + 1;

    let refused = attempt(&engine.directories, &Credential::Management, owner).await;

    let refused = refused.unwrap_err();
    assert!(
        matches!(refused, Failure::Final(ConnectError::ForeignEngine(_))),
        "{refused:?}"
    );
    assert!(engine.accept().await.receive().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn a_client_does_not_use_an_open_directory() {
    let engine = FakeEngine::new();
    let runtime = engine.directories.runtime();
    fs::set_permissions(runtime, Permissions::from_mode(0o755)).unwrap();

    let refused = connect_to(&engine.directories).await.unwrap_err();

    assert!(
        matches!(
            refused,
            ConnectError::Directory(DirectoryError::TooOpen { .. })
        ),
        "{refused:?}"
    );
    engine.expect_no_client().await;
}

#[tokio::test(start_paused = true)]
async fn a_client_waits_for_the_one_that_starts_the_engine_until_its_limit() {
    let (_root, directories) = directories();
    directories.create().unwrap();
    let _starts = LockFile::try_acquire(&directories.startup_lock()).unwrap();

    // The absent program gives a different error if the client does not wait.
    let late = connect_to(&directories).await.unwrap_err();

    assert!(
        matches!(late, ConnectError::TimedOut(limit) if limit == LIMIT),
        "{late:?}"
    );
}

//! Tests of the engine in one process.
//!
//! Tokio pauses the clock. It moves the clock forward only when every task waits, so a limit of two
//! minutes is exact and takes no real time.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener as StdListener;

use tempfile::TempDir;
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;

use super::*;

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

#[tokio::test(start_paused = true)]
async fn an_engine_without_a_client_exits_after_two_minutes() {
    let (_root, directories) = directories();
    let daemon = Daemon::start(&directories).await.unwrap();
    let start = Instant::now();
    let running = daemon.serve(std::future::pending());

    // A process that only connects must not keep the engine running.
    let visitor = async {
        for _ in 0..119 {
            sleep(Duration::from_secs(1)).await;
            let mut stream = UnixStream::connect(directories.socket()).await.unwrap();
            assert_eq!(stream.read(&mut [0]).await.unwrap(), 0, "an end of stream");
        }
    };
    let (reason, ()) = tokio::join!(running, visitor);

    assert_eq!((reason, seconds_since(start)), (StopReason::Idle, 120.0));
    assert!(!directories.socket().exists());
    Daemon::start(&directories)
        .await
        .expect("the locks are free");
}

#[tokio::test(start_paused = true)]
async fn a_start_waits_ten_seconds_for_the_previous_engine() {
    let (_root, directories) = directories();
    directories.create().unwrap();
    let lock = || LockFile::try_acquire(&directories.engine_lock()).unwrap();

    let previous = lock().expect("a free lock");
    let start = Instant::now();
    let refused = Daemon::start(&directories).await;
    assert!(matches!(refused, Err(StartError::EngineRunning(_))));
    assert_eq!(seconds_since(start), 10.0);

    let finish = async {
        sleep(Duration::from_secs(9)).await;
        drop(previous);
    };
    let (daemon, ()) = tokio::join!(Daemon::start(&directories), finish);
    daemon.expect("the previous engine finished in time");
}

#[tokio::test(start_paused = true)]
async fn a_start_refuses_a_data_directory_with_a_writer() {
    let (root, directories) = directories();
    let _first = Daemon::start(&directories).await.unwrap();
    let second = Directories::new(root.path().join("run2"), directories.data()).unwrap();

    let start = Instant::now();
    let refused = Daemon::start(&second).await;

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

        let daemon = Daemon::start(&directories).await;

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
        let daemon = Daemon::start(&directories).await.unwrap();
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

//! Runs the target operations against workers in memory.
//!
//! The tests pause the clock. It then jumps to the next deadline when every task waits, so a test
//! that would hang fails at once.

use std::time::Duration;

use overclock_protocol::ids::{BootId, RuntimeCookie, StartId};
use overclock_protocol::units::{MonotonicNanos, RelativeNanos, UtcNanos};
use overclock_protocol::worker::{CommandEnvelope, ProcessIdentity};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::Instant;

use super::connection::GRACE;
use super::peer::{Peer, enumerated, fault, in_memory_worker};
use super::registry::MAX_TARGETS;
use super::*;

/// Creates a workspace ID.
fn workspace(name: &str) -> WorkspaceId {
    WorkspaceId::new(name).expect("a valid ID")
}

/// Creates an entry of a process. Without a cookie, the runtime did not answer.
fn process(pid: u64, start: &str, cookie: Option<&str>) -> DiscoveredProcess {
    DiscoveredProcess {
        process: ProcessIdentity {
            boot_id: BootId::new("boot-1").expect("a valid ID"),
            pid: ProcessId::new(pid).expect("a valid PID"),
            start_id: StartId::new(start).expect("a valid ID"),
        },
        name: "Shop.Api".to_owned(),
        probe: match cookie {
            Some(cookie) => Probe::Ready {
                runtime_version: "11.0.1".to_owned(),
                runtime_cookie: RuntimeCookie::new(cookie).expect("a valid ID"),
            },
            None => Probe::Unavailable {
                code: FaultCode::TimedOut,
                message: "Try again.".to_owned(),
            },
        },
    }
}

/// Creates the correct answer to a `bind` command.
fn bound(command: &CommandEnvelope) -> Event {
    let Command::Bind(bind) = &command.command else {
        panic!("expected bind, got {command:?}");
    };
    let cookie = bind.runtime_cookie.clone();
    Event::Bound(Bound {
        target_id: bind.target_id.clone(),
        generation: bind.generation,
        runtime_version: "11.0.1".to_owned(),
        runtime_cookie: cookie.unwrap_or_else(|| RuntimeCookie::new("learned").expect("valid")),
        anchor: ClockAnchor {
            monotonic: MonotonicNanos::new(5).expect("in range"),
            utc: UtcNanos::new(7).expect("in range"),
            uncertainty_ns: RelativeNanos::new(1).expect("in range"),
        },
    })
}

/// Creates an empty registry. The receiver gets the worker side of each launched worker.
fn in_memory() -> (Targets, UnboundedReceiver<Peer>) {
    let (launched, peers) = unbounded_channel();
    let targets = Targets::with_launcher(Box::new(move || {
        let (worker, peer) = in_memory_worker();
        launched.send(peer).map_err(io::Error::other)?;
        Ok(worker)
    }));
    (targets, peers)
}

/// Runs one discovery that finds `processes`.
async fn discover(
    targets: &Targets,
    peers: &mut UnboundedReceiver<Peer>,
    name: &str,
    processes: Vec<DiscoveredProcess>,
) -> Vec<Target> {
    let workspace = workspace(name);
    // `join!` runs both futures on this task, so neither needs to own its data.
    let (discovery, ()) = tokio::join!(targets.discover(&workspace), async {
        let mut peer = peers.recv().await.expect("a worker");
        let command = peer.greet().await;
        assert_eq!(command.command, Command::Enumerate(Enumerate { pid: None }));
        peer.answer(enumerated(processes)).await;
        peer.dropped().await;
    });
    let discovery = discovery.expect("a discovery");
    assert_eq!(discovery.omitted.get(), 3);
    discovery.targets
}

/// Runs one bind that the worker answers with the result of `answer`.
async fn bind(
    targets: &Targets,
    peers: &mut UnboundedReceiver<Peer>,
    id: &TargetId,
    answer: impl FnOnce(&CommandEnvelope) -> Event,
) -> Result<BoundWorker, TargetError> {
    let workspace = workspace("w");
    let (result, ()) = tokio::join!(targets.bind(&workspace, id), async {
        let mut peer = peers.recv().await.expect("a worker");
        let command = peer.greet().await;
        peer.answer(answer(&command)).await;
    });
    result
}

/// Returns the code of a refused target.
fn code<T: fmt::Debug>(result: Result<T, TargetError>) -> FaultCode {
    match result {
        Err(TargetError::Refused { code, message }) => {
            assert!(!message.is_empty());
            code
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// Returns the debug text of a worker error, which names the variant and its content.
fn failure<T: fmt::Debug>(result: Result<T, TargetError>) -> String {
    match result {
        Err(TargetError::Worker(error)) => format!("{error:?}"),
        other => panic!("expected a worker error, got {other:?}"),
    }
}

/// Each change of a process gives a new target, and everything else keeps the target.
#[test]
fn an_id_names_one_process() {
    let mut other_boot = process(7, "a", Some("c1"));
    other_boot.process.boot_id = BootId::new("boot-2").expect("a valid ID");
    let known = || process(7, "a", Some("c1"));
    let unknown = || process(7, "a", None);
    // The last column gives the code for the old ID. `None` means that it still names its process.
    let cases = [
        ("same process", known(), "w", known(), true, None),
        ("learned cookie", unknown(), "w", known(), true, None),
        ("failed probe", known(), "w", unknown(), true, None),
        ("other workspace", known(), "v", known(), false, None),
        (
            "new start",
            known(),
            "w",
            process(7, "b", Some("c2")),
            false,
            None,
        ),
        ("new boot", known(), "w", other_boot, false, None),
        (
            "new cookie",
            known(),
            "w",
            process(7, "a", Some("c2")),
            false,
            Some(FaultCode::TargetExited),
        ),
    ];
    for (case, first, second_workspace, mut second, same, old_code) in cases {
        let mut registry = Registry::default();
        let identity = first.process.clone();
        let old = registry.observe(&workspace("w"), first).expect(case);
        second.name = "renamed".to_owned();
        let new = registry
            .observe(&workspace(second_workspace), second)
            .expect(case);
        assert_eq!(new.name, "renamed", "{case}");
        assert_eq!(old.id == new.id, same, "{case}");
        assert_eq!(old.generation == new.generation, same, "{case}");
        assert!(old.generation <= new.generation, "{case}");
        match (registry.resolve(&workspace("w"), &old.id), old_code) {
            (Ok(bind), None) => assert_eq!(bind.process, identity, "{case}"),
            (result, Some(expected)) => assert_eq!(code(result), expected, "{case}"),
            (other, None) => panic!("{case}: {other:?}"),
        }
    }
}

/// A probe that fails does not remove the cookie, so a replaced program still gets a new ID.
#[test]
fn a_known_cookie_stays_known() {
    let mut registry = Registry::default();
    let mut observe = |cookie| {
        let found = process(7, "a", cookie);
        registry.observe(&workspace("w"), found).expect("a target")
    };
    let first = observe(Some("c1"));
    assert_eq!(observe(None).id, first.id);
    assert_ne!(observe(Some("c2")).id, first.id);
}

/// The registry keeps the targets that a worker saw last.
#[test]
fn the_registry_has_a_limit() {
    let mut registry = Registry::default();
    let here = workspace("w");
    let mut observe = |pid| {
        let found = process(pid, "a", Some("c"));
        registry.observe(&here, found).expect("a target").id
    };
    let pinned = observe(1);
    let ids: Vec<_> = (2..=10_000)
        .map(|pid| {
            // A process that each discovery sees again must stay.
            assert_eq!(observe(1), pinned);
            observe(pid)
        })
        .collect();

    let (dropped, kept) = ids.split_at(10_000 - MAX_TARGETS);
    for id in dropped {
        let result = registry.resolve(&here, id);
        assert!(matches!(result, Err(TargetError::NotFound)), "{result:?}");
    }
    for id in kept.iter().chain([&pinned]) {
        registry.resolve(&here, id).expect("a kept target");
    }
    assert_eq!(registry.len(), (MAX_TARGETS, MAX_TARGETS));
}

/// The largest valid answer works, and a target shows no identity of the operating system.
#[tokio::test(start_paused = true)]
async fn a_full_list_becomes_targets() {
    let (targets, mut peers) = in_memory();
    let list: Vec<_> = (1..=512)
        .map(|pid| {
            let mut found = process(pid, "secret-start", Some("secret-cookie"));
            found.name = "語".repeat(128);
            if pid % 2 == 0 {
                found.probe = Probe::Unavailable {
                    code: FaultCode::AccessDenied,
                    message: "m".repeat(300),
                };
            }
            found
        })
        .collect();
    let first = discover(&targets, &mut peers, "w", list.clone()).await;
    assert_eq!(first.len(), 512);
    let ids: HashSet<_> = first.iter().map(|target| &target.id).collect();
    assert_eq!(ids.len(), 512);
    let text = format!("{first:?}");
    assert!(!text.contains("secret") && !text.contains("boot-1"));
    let digits = first[0].id.as_str().strip_prefix("tgt_").expect("a prefix");
    assert_eq!(digits.len(), 32);

    assert_eq!(discover(&targets, &mut peers, "w", list).await, first);
}

/// A restarted process with the same PID gets a new ID, and the old ID never reaches it.
#[tokio::test(start_paused = true)]
async fn an_old_id_never_reaches_a_new_process() {
    let (targets, mut peers) = in_memory();
    let here = workspace("w");
    let old = discover(&targets, &mut peers, "w", vec![process(7, "a", None)]).await;
    let new = discover(&targets, &mut peers, "w", vec![process(7, "b", None)]).await;
    assert!(new[0].id != old[0].id && new[0].generation > old[0].generation);

    let result = bind(&targets, &mut peers, &old[0].id, |command| {
        let Command::Bind(bind) = &command.command else {
            panic!("expected bind, got {command:?}");
        };
        assert_eq!(bind.process, process(7, "a", None).process);
        fault(FaultCode::TargetExited)
    });
    assert_eq!(code(result.await), FaultCode::TargetExited);
    // The answer is final, so the engine does not start another worker.
    let again = targets.bind(&here, &old[0].id).await;
    assert_eq!(code(again), FaultCode::TargetExited);
    assert!(peers.try_recv().is_err(), "a worker for a dead target");

    let worker = bind(&targets, &mut peers, &new[0].id, bound).await;
    let worker = worker.expect("a bound worker");
    assert_eq!(worker.target_id(), &new[0].id);
    assert_eq!(worker.generation(), new[0].generation);
    assert_eq!(worker.runtime_version(), "11.0.1");
    assert_eq!(worker.anchor().utc.get(), 7);
    worker.close().await;

    // The worker said that the process ended, so even the same identity gets a new ID.
    let later = discover(&targets, &mut peers, "w", vec![process(7, "a", None)]).await;
    assert_ne!(later[0].id, old[0].id);
}

/// Another fault leaves the target usable, because the process can still run.
#[tokio::test(start_paused = true)]
async fn a_refused_bind_can_run_again() {
    let (targets, mut peers) = in_memory();
    let found = discover(&targets, &mut peers, "w", vec![process(7, "a", None)]).await;
    let refused = |_: &CommandEnvelope| fault(FaultCode::AccessDenied);
    let result = bind(&targets, &mut peers, &found[0].id, refused).await;
    assert_eq!(code(result), FaultCode::AccessDenied);
    let result = bind(&targets, &mut peers, &found[0].id, bound).await;
    result.expect("a bound worker").close().await;

    // The first bind learned the cookie, so another cookie is another program.
    let replaced = vec![process(7, "a", Some("other"))];
    let later = discover(&targets, &mut peers, "w", replaced).await;
    assert_ne!(later[0].id, found[0].id);
}

/// An ID that the workspace does not have never starts a worker.
#[tokio::test(start_paused = true)]
async fn a_foreign_id_is_not_found() {
    let (targets, mut peers) = in_memory();
    let found = discover(&targets, &mut peers, "w", vec![process(7, "a", None)]).await;
    let unknown = TargetId::new("tgt_00000000000000000000000000000000").expect("a valid ID");
    for (name, id) in [("other", &found[0].id), ("w", &unknown)] {
        let result = targets.bind(&workspace(name), id).await;
        assert!(matches!(result, Err(TargetError::NotFound)), "{result:?}");
    }
    assert!(peers.try_recv().is_err(), "a worker for an unknown ID");
}

/// A discovery that finds another program while a worker attaches makes the bind fail.
#[tokio::test(start_paused = true)]
async fn a_bind_sees_a_replacement_during_the_attach() {
    // With an unknown cookie, the discovery teaches the same target a cookie that the worker of the
    // bind does not report.
    for cookie in [Some("c1"), None] {
        let (targets, mut peers) = in_memory();
        let here = workspace("w");
        let list = vec![process(7, "a", cookie)];
        let found = discover(&targets, &mut peers, "w", list).await;
        let (result, ()) = tokio::join!(targets.bind(&here, &found[0].id), async {
            let mut peer = peers.recv().await.expect("a worker");
            let command = peer.greet().await;
            let replaced = vec![process(7, "a", Some("c2"))];
            discover(&targets, &mut peers, "w", replaced).await;
            peer.answer(bound(&command)).await;
            peer.dropped().await;
        });
        assert_eq!(code(result), FaultCode::TargetExited, "{cookie:?}");

        // The reported exit is final, so a second bind fails before it starts a worker.
        let again = targets.bind(&here, &found[0].id).await;
        assert_eq!(code(again), FaultCode::TargetExited, "{cookie:?}");
        assert!(peers.try_recv().is_err(), "{cookie:?}: a worker started");
    }
}

/// A selected PID goes through the same registry, and the answer must be that process.
#[tokio::test(start_paused = true)]
async fn inspect_pid_accepts_only_that_process() {
    let (targets, mut peers) = in_memory();
    let here = workspace("w");
    let pid = ProcessId::new(7).expect("a valid PID");
    let listed = discover(&targets, &mut peers, "w", vec![process(7, "a", None)]).await;
    let wrong = r#"Protocol("the answer is not the one process")"#;
    let cases = [
        (enumerated(vec![process(7, "a", None)]), None),
        (enumerated(vec![]), Some(wrong)),
        (enumerated(vec![process(8, "a", None)]), Some(wrong)),
        (
            enumerated(vec![process(7, "a", None), process(8, "a", None)]),
            Some(wrong),
        ),
    ];
    for (event, expected) in cases {
        let (result, ()) = tokio::join!(targets.inspect_pid(&here, pid), async {
            let mut peer = peers.recv().await.expect("a worker");
            let command = peer.greet().await;
            let pid = Some(pid);
            assert_eq!(command.command, Command::Enumerate(Enumerate { pid }));
            peer.answer(event).await;
            peer.dropped().await;
        });
        match expected {
            None => assert_eq!(result.expect("a target"), listed[0]),
            Some(expected) => assert_eq!(failure(result), expected),
        }
    }

    for expected in [
        FaultCode::TargetExited,
        FaultCode::AccessDenied,
        FaultCode::TargetExcluded,
    ] {
        let (result, ()) = tokio::join!(targets.inspect_pid(&here, pid), async {
            let mut peer = peers.recv().await.expect("a worker");
            peer.greet().await;
            peer.answer(fault(expected.clone())).await;
        });
        assert_eq!(code(result), expected);
    }
}

/// Each list that breaks a limit is refused as a whole.
#[tokio::test(start_paused = true)]
async fn a_list_outside_the_limits_is_refused() {
    let many = "the list has too many processes";
    let repeated = "the list repeats a process";
    let mut cases = vec![
        ((1..=513).map(|pid| process(pid, "a", None)).collect(), many),
        (vec![process(7, "a", None), process(7, "b", None)], repeated),
    ];
    // The last character of the long name has two code units, so a count of characters accepts it.
    for name in [format!("{}😀", "x".repeat(127)), "\u{1b}[2J".to_owned()] {
        let found = DiscoveredProcess {
            name,
            ..process(1, "a", None)
        };
        cases.push((vec![found], "a process name is not valid"));
    }
    for message in ["m".repeat(301), "two\nlines".to_owned(), "é".to_owned()] {
        let code = FaultCode::Internal;
        let found = DiscoveredProcess {
            probe: Probe::Unavailable { code, message },
            ..process(1, "a", None)
        };
        cases.push((vec![found], "a probe message is not valid"));
    }
    for runtime_version in ["1".repeat(65), "11.0.1+sha".to_owned()] {
        let runtime_cookie = RuntimeCookie::new("c").expect("a valid ID");
        let found = DiscoveredProcess {
            probe: Probe::Ready {
                runtime_version,
                runtime_cookie,
            },
            ..process(1, "a", None)
        };
        cases.push((vec![found], "a runtime version is not valid"));
    }

    let (targets, mut peers) = in_memory();
    let here = workspace("w");
    for (processes, rule) in cases {
        let (result, ()) = tokio::join!(targets.discover(&here), async {
            let mut peer = peers.recv().await.expect("a worker");
            peer.greet().await;
            peer.answer(enumerated(processes)).await;
            peer.dropped().await;
        });
        assert_eq!(failure(result), format!("Protocol({rule:?})"));
    }
    assert_eq!(targets.registry().len(), (0, 0));
}

/// Creates the answer to a `bind` command with one change.
fn altered(command: &CommandEnvelope, change: impl FnOnce(&mut Bound)) -> Event {
    let mut event = bound(command);
    if let Event::Bound(bound) = &mut event {
        change(bound);
    }
    event
}

/// Creates a wrong answer to a `bind` command.
type WrongAnswer = fn(&CommandEnvelope) -> Event;

/// An answer about another target ends the worker and leaves the target usable.
#[tokio::test(start_paused = true)]
async fn a_bind_accepts_only_its_target() {
    let other = r#"Protocol("the worker attached to another target")"#;
    let cases: [(WrongAnswer, &str); 5] = [
        (
            |command| altered(command, |bound| bound.generation = TargetGeneration::MAX),
            r#"Protocol("the event has another generation")"#,
        ),
        (
            |command| {
                let id = TargetId::new("tgt_1").expect("a valid ID");
                altered(command, |bound| bound.target_id = id)
            },
            other,
        ),
        (
            |command| {
                let cookie = RuntimeCookie::new("c2").expect("a valid ID");
                altered(command, |bound| bound.runtime_cookie = cookie)
            },
            other,
        ),
        (
            |command| altered(command, |bound| bound.runtime_version = "1".repeat(65)),
            r#"Protocol("a runtime version is not valid")"#,
        ),
        (
            |_| enumerated(vec![]),
            r#"Protocol("the event does not answer bind")"#,
        ),
    ];
    let (targets, mut peers) = in_memory();
    let here = workspace("w");
    let list = vec![process(7, "a", Some("c1"))];
    let id = discover(&targets, &mut peers, "w", list).await.remove(0).id;
    for (answer, expected) in cases {
        let (result, ()) = tokio::join!(targets.bind(&here, &id), async {
            let mut peer = peers.recv().await.expect("a worker");
            let command = peer.greet().await;
            peer.answer(answer(&command)).await;
            peer.dropped().await;
        });
        assert_eq!(failure(result), expected);
    }
    let result = bind(&targets, &mut peers, &id, bound).await;
    result.expect("a usable target").close().await;
}

/// Each operation gives a silent worker its own timeout.
#[tokio::test(start_paused = true)]
async fn each_operation_has_a_deadline() {
    let (targets, mut peers) = in_memory();
    let here = workspace("w");
    let found = discover(&targets, &mut peers, "w", vec![process(7, "a", None)]).await;
    let pid = found[0].pid;
    for (step, timeout_ms) in [
        ("discover", LIST_TIMEOUT_MS),
        ("inspect_pid", EXAMINE_TIMEOUT_MS),
        ("bind", EXAMINE_TIMEOUT_MS),
    ] {
        let start = Instant::now();
        let operation = async {
            match step {
                "inspect_pid" => failure(targets.inspect_pid(&here, pid).await),
                "bind" => failure(targets.bind(&here, &found[0].id).await),
                _ => failure(targets.discover(&here).await),
            }
        };
        let (error, ()) = tokio::join!(operation, async {
            let mut peer = peers.recv().await.expect("a worker");
            let command = peer.greet().await;
            assert_eq!(command.timeout_ms.get(), timeout_ms, "{step}");
            peer.dropped().await;
        });
        assert_eq!(error, "TimedOut", "{step}");
        assert_eq!(start.elapsed(), Duration::from_millis(timeout_ms) + GRACE);
    }
}

/// Only one discovery runs at a time, and a dropped one makes room for the next.
#[tokio::test(start_paused = true)]
async fn a_cancelled_discovery_ends_its_worker() {
    let (targets, mut peers) = in_memory();
    let targets = std::sync::Arc::new(targets);
    let start = || {
        let targets = targets.clone();
        // `spawn` compiles only when the future is `Send`, which the daemon needs.
        tokio::spawn(async move { targets.discover(&workspace("w")).await })
    };
    let first = start();
    let mut abandoned = peers.recv().await.expect("a worker");
    abandoned.greet().await;
    let second = start();
    // This gives the second task the time to run into the lock.
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(peers.try_recv().is_err(), "two discoveries at once");

    first.abort();
    abandoned.dropped().await;
    let mut peer = peers.recv().await.expect("a worker");
    peer.greet().await;
    peer.answer(enumerated(vec![])).await;
    second.await.expect("no panic").expect("a discovery");
}

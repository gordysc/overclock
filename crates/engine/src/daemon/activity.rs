//! The count of the things that keep the engine running.

use std::sync::Arc;

use tokio::sync::watch;

/// The state that all clones of an [`Activity`] share.
#[derive(Debug)]
enum State {
    /// The engine runs. The number counts the guards.
    Open(usize),
    /// The engine stops. Nothing can start again.
    Closed,
}

/// Counts the reasons to keep the engine running. Clones share one count.
#[derive(Debug, Clone)]
pub(super) struct Activity(Arc<watch::Sender<State>>);

/// One reason to keep the engine running. It ends when the value is dropped.
#[derive(Debug)]
pub(super) struct ActivityGuard(Activity);

/// Reports changes of the count.
pub(super) struct Changes(watch::Receiver<State>);

impl Activity {
    /// Starts without a reason to run.
    pub(super) fn new() -> Self {
        Self(Arc::new(watch::Sender::new(State::Open(0))))
    }

    /// Adds a reason to run, or returns `None` when the engine already stops.
    pub(super) fn hold(&self) -> Option<ActivityGuard> {
        // The closure runs under a lock, so it cannot overlap with `close_if_idle`.
        let held = self.0.send_if_modified(|state| match state {
            State::Open(count) => {
                *count += 1;
                true
            }
            State::Closed => false,
        });
        held.then(|| ActivityGuard(self.clone()))
    }

    /// Refuses new guards from now on, if no guard exists. Returns whether it did.
    pub(super) fn close_if_idle(&self) -> bool {
        self.0.send_if_modified(|state| {
            let idle = matches!(state, State::Open(0));
            if idle {
                *state = State::Closed;
            }
            idle
        })
    }

    /// Returns a value that reports the changes from now on.
    pub(super) fn changes(&self) -> Changes {
        Changes(self.0.subscribe())
    }
}

impl Changes {
    /// Waits until the count is different, or was different since the last call.
    pub(super) async fn next(&mut self) {
        // The sender lives as long as the engine. If it is gone, no change can come.
        if self.0.changed().await.is_err() {
            std::future::pending().await
        }
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        self.0.0.send_modify(|state| {
            if let State::Open(count) = state {
                *count -= 1;
            }
        });
    }
}

//! Work that the engine finishes, also when the client that asked for it is gone.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use overclock_protocol::client::{ErrorCode, RequestError};
use tokio::task::{JoinError, JoinSet};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use super::activity::Activity;
use super::requests::error;

/// The time that a dropped job has to disappear. Only a job that blocks its thread needs it.
const ABORT_LIMIT: Duration = Duration::from_secs(1);

/// Runs the accepted jobs of one engine. Clones share the same jobs.
#[derive(Clone)]
pub struct Jobs(Arc<Shared>);

/// The state that all clones of a [`Jobs`] share.
struct Shared {
    /// The jobs that run, or `None` after the engine stopped them.
    running: Mutex<Option<JoinSet<()>>>,
    /// Tells every job that the engine stops.
    stop: CancellationToken,
    /// Each job keeps the engine running.
    activity: Activity,
}

impl Jobs {
    /// Starts without a job.
    pub(super) fn new(activity: Activity) -> Self {
        Self(Arc::new(Shared {
            running: Mutex::new(Some(JoinSet::new())),
            stop: CancellationToken::new(),
            activity,
        }))
    }

    /// Accepts a job. The engine keeps it until it ends, so no client can stop it.
    ///
    /// `job` gets a token that is cancelled when the engine stops. The job then has 5 seconds to
    /// finish its work, and after that the engine drops it. Do not use the token of the request
    /// here, because that one ends with the request.
    ///
    /// The function does not wait. A handler that calls it and then answers cannot be interrupted
    /// between the two steps.
    ///
    /// # Errors
    ///
    /// Returns an error when the engine already stops. The job does not run then.
    ///
    /// # Panics
    ///
    /// Panics when a different thread panicked while it held the list of jobs.
    pub fn accept<F, W>(&self, job: F) -> Result<(), RequestError>
    where
        F: FnOnce(CancellationToken) -> W,
        W: Future<Output = ()> + Send + 'static,
    {
        let stopping = || error(ErrorCode::Overloaded, "the engine stops");
        let guard = self.0.activity.hold().ok_or_else(stopping)?;
        let work = job(self.0.stop.clone());

        let mut running = self.0.running.lock().expect("lock poisoned");
        let running = running.as_mut().ok_or_else(stopping)?;
        // The set keeps each result until somebody asks for it.
        while let Some(ended) = running.try_join_next() {
            report(ended);
        }
        running.spawn(async move {
            // The name binds the guard to this future, also when the engine drops the future.
            let _guard = guard;
            work.await;
        });
        Ok(())
    }

    /// Asks all jobs to stop, waits up to `limit`, and drops the jobs that are left.
    pub(super) async fn stop(&self, limit: Duration) {
        self.0.stop.cancel();
        // `take` leaves `None`, which refuses new jobs. The lock ends with this statement.
        let running = self.0.running.lock().expect("lock poisoned").take();
        let Some(mut running) = running else { return };
        if timeout(limit, drain(&mut running)).await.is_err() {
            tracing::warn!(jobs = running.len(), "dropped the jobs that did not stop");
            running.abort_all();
            let _ = timeout(ABORT_LIMIT, drain(&mut running)).await;
        }
    }
}

/// Waits until every job ended.
async fn drain(running: &mut JoinSet<()>) {
    while let Some(ended) = running.join_next().await {
        report(ended);
    }
}

/// Logs a job that panicked.
fn report(ended: Result<(), JoinError>) {
    if let Err(error) = ended
        && error.is_panic()
    {
        tracing::error!(%error, "a job failed");
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_that_blocks_its_thread_cannot_stop_the_exit() {
        let jobs = Jobs::new(Activity::new());
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let job = |_stop| async move {
            let _ = blocked.recv();
        };
        jobs.accept(job).unwrap();
        // Gives the job time to reach the blocking call.
        thread::sleep(Duration::from_millis(50));

        let limit = Duration::from_millis(50);
        let stopped = timeout(Duration::from_secs(5), jobs.stop(limit)).await;

        stopped.expect("the stop must not wait for the job");
        assert!(
            jobs.accept(|_stop| async {}).is_err(),
            "no job after the stop"
        );
        drop(release);
    }
}

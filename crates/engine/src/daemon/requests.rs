//! The requests that run at one time for one connection, and how each one ends.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use overclock_protocol::client::{ErrorCode, RequestError, RetryAfterMillis};
use overclock_protocol::ids::RequestId;
use tokio::task::JoinError;
use tokio::time::{Instant, sleep_until};
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

use super::access::Caller;
use super::jobs::Jobs;

/// The most requests of one connection at one time. A request counts until its response is written.
pub(super) const MAX_REQUESTS: usize = 32;
/// The time that a client waits after [`MAX_REQUESTS`].
const RETRY_AFTER_MS: u64 = 250;

/// What the work of one request can use.
#[derive(Clone)]
pub struct RequestContext {
    /// The client that sent the request.
    caller: Caller,
    /// The jobs of the engine.
    jobs: Jobs,
    /// Ends with the request.
    ended: CancellationToken,
}

impl RequestContext {
    /// Collects the parts for one request.
    pub(super) fn new(caller: Caller, jobs: Jobs, ended: CancellationToken) -> Self {
        Self {
            caller,
            jobs,
            ended,
        }
    }

    /// Returns the client that sent the request.
    pub fn caller(&self) -> &Caller {
        &self.caller
    }

    /// Returns the jobs of the engine, for work that must outlive the request.
    pub fn jobs(&self) -> &Jobs {
        &self.jobs
    }

    /// Returns a token that is cancelled when the request ends for any reason.
    ///
    /// The engine also drops the future of the request then. Only work outside that future, for
    /// example in `spawn_blocking`, needs the token.
    pub fn ended(&self) -> &CancellationToken {
        &self.ended
    }
}

/// The requests in flight of one connection. Clones share the same table.
#[derive(Clone, Default)]
pub(super) struct RequestTable(Arc<Mutex<HashMap<RequestId, CancellationToken>>>);

/// One place in a [`RequestTable`]. The place is free again when the value is dropped.
pub(super) struct InFlight {
    /// The table with the place.
    table: RequestTable,
    /// The request.
    request_id: RequestId,
    /// Ends the request.
    pub(super) token: CancellationToken,
}

impl RequestTable {
    /// Locks the table.
    fn lock(&self) -> MutexGuard<'_, HashMap<RequestId, CancellationToken>> {
        self.0.lock().expect("lock poisoned")
    }

    /// Refuses the ID of a request that is in flight.
    pub(super) fn check_unused(&self, request_id: &RequestId) -> Result<(), RequestError> {
        if self.lock().contains_key(request_id) {
            let message = "a request with this ID is still in flight";
            return Err(error(ErrorCode::InvalidRequest, message));
        }
        Ok(())
    }

    /// Takes a place for a request whose ID passed [`check_unused`](Self::check_unused).
    pub(super) fn begin(&self, request_id: &RequestId) -> Result<InFlight, RequestError> {
        let mut requests = self.lock();
        if requests.len() >= MAX_REQUESTS {
            let message = "the connection has too many requests in flight";
            return Err(RequestError {
                retry_after_ms: RetryAfterMillis::new(RETRY_AFTER_MS).ok(),
                ..error(ErrorCode::Overloaded, message)
            });
        }
        let token = CancellationToken::new();
        requests.insert(request_id.clone(), token.clone());
        Ok(InFlight {
            table: self.clone(),
            request_id: request_id.clone(),
            token,
        })
    }

    /// Cancels a request. An unknown ID, or a request that already ended, changes nothing.
    pub(super) fn cancel(&self, request_id: &RequestId) {
        if let Some(token) = self.lock().get(request_id) {
            token.cancel();
        }
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.table.lock().remove(&self.request_id);
    }
}

/// Runs `work` until it ends, `token` is cancelled or `deadline` comes. Gives exactly one outcome.
///
/// `cancelled` and `deadline_exceeded` mean that the work did not finish. A request that accepts a job
/// as its last step thus never reports one of them for a job that runs.
///
/// The work is gone and the token is cancelled when this function returns. When the caller drops this
/// future, because the client left, the work ends at its next `await`.
pub(super) async fn finish<T: Send + 'static>(
    work: impl Future<Output = Result<T, RequestError>> + Send + 'static,
    token: &CancellationToken,
    deadline: Instant,
) -> Result<T, RequestError> {
    let _ended = token.clone().drop_guard();
    // A panic ends only a task of its own. Here it becomes an error for the client.
    let mut work = AbortOnDropHandle::new(tokio::spawn(work));
    let refusal = tokio::select! {
        biased;
        done = &mut work => return done.unwrap_or_else(|failure| Err(defect(&failure))),
        () = token.cancelled() => error(ErrorCode::Cancelled, "the client cancelled the request"),
        () = sleep_until(deadline) => {
            error(ErrorCode::DeadlineExceeded, "the timeout of the request ended first")
        }
    };
    // `abort` only asks. The work can finish at this moment on a different thread, and then its
    // result counts.
    work.abort();
    match work.await {
        Ok(result) => result,
        Err(failure) if failure.is_cancelled() => Err(refusal),
        Err(failure) => Err(defect(&failure)),
    }
}

/// Logs work that panicked, and returns the error for the client.
fn defect(failure: &JoinError) -> RequestError {
    tracing::error!(%failure, "a request failed");
    error(ErrorCode::Internal, "the engine has a defect")
}

/// Builds an error without a time to retry.
pub(super) fn error(code: ErrorCode, message: &str) -> RequestError {
    RequestError {
        code,
        message: message.to_owned(),
        retry_after_ms: None,
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_33rd_request_waits_until_a_place_is_free() {
        let table = RequestTable::default();
        let begin = |number: usize| table.begin(&RequestId::new(format!("r{number}")).unwrap());
        let mut running: Vec<_> = (0..MAX_REQUESTS)
            .map(|number| begin(number).unwrap_or_else(|error| panic!("{number}: {error:?}")))
            .collect();

        let refused = begin(MAX_REQUESTS).err().expect("no place");
        assert_eq!(refused.code, ErrorCode::Overloaded);
        assert!(refused.retry_after_ms.is_some());
        // The check of the ID does not need a place, so a new `cancel` passes also in a full table.
        let check =
            |number: usize| table.check_unused(&RequestId::new(format!("r{number}")).unwrap());
        assert_eq!(check(0).unwrap_err().code, ErrorCode::InvalidRequest);
        assert_eq!(check(MAX_REQUESTS), Ok(()));
        running.pop();
        assert!(begin(MAX_REQUESTS).is_ok());
    }

    /// Returns a time that no test reaches.
    fn later() -> Instant {
        Instant::now() + Duration::from_secs(600)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn work_that_finishes_during_a_cancel_gives_its_result() {
        let token = CancellationToken::new();
        let cancelled = token.clone();
        let work = async move {
            cancelled.cancel();
            // The other thread sees the cancel now, but this work has no `await` left.
            thread::sleep(Duration::from_millis(50));
            Ok("accepted")
        };
        assert_eq!(finish(work, &token, later()).await, Ok("accepted"));
    }

    #[tokio::test(start_paused = true)]
    async fn the_work_is_gone_when_the_request_ends() {
        for cancel in [true, false] {
            let held = Arc::new(());
            let inside = Arc::clone(&held);
            let work = async move {
                let _inside = inside;
                std::future::pending::<Result<(), _>>().await
            };
            let token = CancellationToken::new();
            let (deadline, code) = if cancel {
                token.cancel();
                (later(), ErrorCode::Cancelled)
            } else {
                (Instant::now(), ErrorCode::DeadlineExceeded)
            };
            let start = Instant::now();
            assert_eq!(finish(work, &token, deadline).await.unwrap_err().code, code);
            assert_eq!(Instant::now(), start, "{code:?}");
            assert_eq!(Arc::strong_count(&held), 1, "{code:?}");
            assert!(token.is_cancelled());
        }
    }
}

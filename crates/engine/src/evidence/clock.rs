//! The clocks that the evidence store reads. Tests replace them.

use std::fmt;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use overclock_protocol::units::{MonotonicNanos, UtcNanos};
use rustix::time::{ClockId, clock_gettime};

/// Gives the current time.
pub trait Clock: fmt::Debug + Send + Sync {
    /// Returns a time that never goes back. Use it to measure an age.
    fn now(&self) -> Instant;

    /// Returns the UTC time. It can jump when someone sets the clock of the machine.
    fn utc(&self) -> UtcNanos;

    /// Returns the time on the monotonic clock of the machine, which the workers also use.
    fn monotonic(&self) -> MonotonicNanos;
}

/// The clocks of the operating system.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn utc(&self) -> UtcNanos {
        // An `i64` of nanoseconds ends in the year 2262. A clock outside its range gives the limit.
        let nanos = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_nanos()).unwrap_or(i64::MAX),
            Err(before) => i64::try_from(before.duration().as_nanos()).map_or(i64::MIN, |n| -n),
        };
        UtcNanos::new(nanos).expect("every i64 is a valid UTC time")
    }

    fn monotonic(&self) -> MonotonicNanos {
        let time = clock_gettime(ClockId::Monotonic);
        let nanos = time.tv_sec.saturating_mul(1_000_000_000) + time.tv_nsec;
        MonotonicNanos::new(nanos).expect("the clock starts at zero")
    }
}

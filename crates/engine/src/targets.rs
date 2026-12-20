//! Discovery and resolution of .NET processes and Aspire resources.

// Private modules. `pub use` below makes the types that a caller needs visible at `targets::`.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the target registry will use it")
)]
mod connection;
#[cfg(test)]
mod connection_tests;
#[cfg(test)]
mod peer;
#[expect(dead_code, reason = "the target registry will use it")]
mod worker;

pub use connection::WorkerError;
pub use worker::{RelativeProgramError, WorkerCommand};

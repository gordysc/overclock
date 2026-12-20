//! Versioned messages between Overclock processes: the engine, its clients and its workers.
//!
//! `contracts/README.md` describes the wire contract for an implementation in any language. The
//! modules other than [`client`] and [`worker`] hold the parts that every schema shares.

#[cfg(test)]
mod bindings;
pub mod client;
pub mod endpoint;
pub mod frame;
pub mod ids;
pub mod message;
pub mod sequence;
// No `pub`: only this crate can use the module.
mod strict_json;
pub mod units;
pub mod version;
pub mod worker;

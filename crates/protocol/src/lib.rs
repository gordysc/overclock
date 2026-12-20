//! Versioned messages between Overclock processes: the engine, its clients and its workers.
//!
//! `contracts/README.md` describes the wire contract for an implementation in any language.

pub mod frame;
pub mod ids;
pub mod sequence;
pub mod units;
pub mod version;

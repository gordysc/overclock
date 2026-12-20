//! Headless engine that owns targets, captures and saved evidence.

// Each `pub mod` line loads `src/<name>.rs` and makes the module visible to other crates.
// The documentation for a module is the `//!` comment at the top of its own file.
pub mod analysis;
pub mod capture;
pub mod daemon;
pub mod evidence;
pub mod targets;

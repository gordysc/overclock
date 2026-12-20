//! Generates the Tauri context and permission manifests.
//!
//! Cargo compiles and runs this file before it compiles the crate.

/// Processes `tauri.conf.json` and the capability files.
fn main() {
    // This exits with an error when a file is invalid, which fails the build.
    tauri_build::build();
}

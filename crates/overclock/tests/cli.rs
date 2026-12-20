//! Runs the built `overclock` executable.
//!
//! Cargo compiles each file in `tests/` as a separate crate. These tests therefore see only what a
//! user sees: arguments, output and the exit code.

use std::process::{Command, Output};

/// Runs the executable with `args`, waits for it to exit and returns its captured output.
///
/// `&[&str]` is a borrowed slice, so a caller can pass an array literal without an allocation.
///
/// # Panics
///
/// Panics when the operating system cannot start the executable.
fn overclock(args: &[&str]) -> Output {
    // Cargo sets this variable while it compiles the tests. `env!` reads it at compile time, so a
    // missing executable is a build error and not a test failure.
    Command::new(env!("CARGO_BIN_EXE_overclock"))
        .args(args)
        .output()
        .expect("the overclock executable should start")
}

/// `--version` succeeds and prints the version from Cargo.toml.
#[test]
fn version_flag_prints_the_package_version() {
    let output = overclock(&["--version"]);

    // The extra argument prints the whole `Output` when the assertion fails.
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        // Process output is raw bytes. The lossy conversion replaces invalid UTF-8 and cannot fail.
        String::from_utf8_lossy(&output.stdout).trim(),
        // `concat!` joins the literals at compile time.
        concat!("overclock ", env!("CARGO_PKG_VERSION"))
    );
}

/// An unknown argument fails with clap's usage exit code and leaves stdout empty.
#[test]
fn unknown_arguments_are_rejected() {
    let output = overclock(&["--unknown"]);

    // `code()` returns an `Option` because a process that a signal kills has no exit code.
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
}

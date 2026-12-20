//! Runs the built `overclock` executable.

use std::process::{Command, Output};

fn overclock(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_overclock"))
        .args(args)
        .output()
        .expect("the overclock executable should start")
}

#[test]
fn version_flag_prints_the_package_version() {
    let output = overclock(&["--version"]);

    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        concat!("overclock ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn unknown_arguments_are_rejected() {
    let output = overclock(&["--unknown"]);

    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
}

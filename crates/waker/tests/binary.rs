//! The program itself.

use std::fs;
use std::process::{Command, Output};

const PROGRAM: &str = env!("CARGO_BIN_EXE_harbormaster-waker");

fn run(args: &[&str]) -> Output {
    Command::new(PROGRAM).args(args).output().unwrap()
}

/// Checks a file with this text, and gives the exit code and what was printed.
fn check(name: &str, text: &str) -> (Option<i32>, String, String) {
    let name = format!("harbormaster-waker-{name}-{}", std::process::id());
    let file = std::env::temp_dir().join(name);
    fs::write(&file, text).unwrap();
    let output = run(&["check", file.to_str().unwrap()]);
    fs::remove_file(&file).unwrap();
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn a_config_is_checked() {
    let text = format!("[pc/alice]\nprogram = {PROGRAM}\n");
    let (code, out, error) = check("right", &text);
    assert_eq!((code, error.as_str()), (Some(0), ""));
    assert!(out.contains("pc/alice: "), "{out}");
    assert!(out.contains("at most 6 runs an hour"), "{out}");

    let (code, out, error) = check("wrong", "[pc/alice]\nprogam = x\n");
    assert_eq!((code, out.as_str()), (Some(1), ""));
    assert!(
        error.contains("line 1: \"pc/alice\" has no `program`"),
        "{error}"
    );
}

#[test]
fn anything_else_is_a_wrong_call() {
    for args in [&[][..], &["check"], &["run", "x"], &["check", "a", "b"]] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("usage: harbormaster-waker "), "{error}");
    }
    assert_eq!(run(&["check", "no such file"]).status.code(), Some(1));
}

#[test]
fn a_run_needs_an_address_and_a_config() {
    // A name could lead to another server tomorrow.
    let output = run(&["run", "localhost:7878", "config", "folder"]);
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("is not an address with a port"), "{error}");

    let output = run(&["run", "127.0.0.1:9", "no such file", "folder"]);
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("nobody is started: \"no such file\""),
        "{error}"
    );
}

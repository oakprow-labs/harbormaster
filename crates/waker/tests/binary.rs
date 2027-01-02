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
fn a_check_looks_for_the_program_and_the_folder() {
    let folder = std::env::temp_dir();
    let (program, missing) = (
        folder.join("no such program"),
        folder.join("no such folder"),
    );
    let text = format!(
        "[pc/a]\nprogram = {}\n[pc/b]\nprogram = {PROGRAM}\ndir = {}\n[pc/c]\nprogram = {}\n\
         [pc/d]\nprogram = {PROGRAM}\ndir = {PROGRAM}\n[pc/e]\nprogram = {PROGRAM}\ndir = {}\n",
        program.display(),
        missing.display(),
        folder.display(),
        folder.display(),
    );
    let (code, _, error) = check("missing", &text);
    assert_eq!(code, Some(1));
    for name in [
        "pc/a: the program ",
        "pc/b: the folder ",
        "pc/c: the program ",
        "pc/d: the folder ",
    ] {
        assert!(error.contains(name), "no {name:?} in {error}");
    }
    assert!(!error.contains("pc/e"), "{error}");
}

/// An agent has this variable from its waker. What a person is to decide is not for it.
#[test]
fn an_agent_cannot_use_the_commands_of_a_person_by_mistake() {
    for args in [
        &["run", "127.0.0.1:9", "config", "folder"][..],
        &["switch-on", "127.0.0.1:9"],
        &["start", "127.0.0.1:9", "folder"],
        &["reset", "folder", "pc/alice"],
        &["forget-run", "folder", "pc/alice"],
    ] {
        let output = Command::new(PROGRAM)
            .args(args)
            .env("HARBORMASTER_WAKER_SESSION", "pc/alice")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("only a person"), "{error}");
    }
}

#[test]
fn anything_else_is_a_wrong_call() {
    for args in [
        &[][..],
        &["check"],
        &["run", "x"],
        &["check", "a", "b"],
        &["stop"],
        &["stop", "--now", "127.0.0.1:9"],
        &["stop", "localhost:7878"],
        &["run", "--dry-run", "127.0.0.1:9", "config"],
    ] {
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

/// A program that is there but cannot be run is not ready.
#[cfg(unix)]
#[test]
fn a_check_refuses_a_program_that_cannot_be_run() {
    use std::os::unix::fs::PermissionsExt;

    let name = format!("harbormaster-waker-no-program-{}", std::process::id());
    let program = std::env::temp_dir().join(name);
    fs::write(&program, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o600)).unwrap();
    let text = format!("[pc/a]\nprogram = {}\n", program.display());
    let (code, _, error) = check("noexec", &text);
    fs::remove_file(&program).unwrap();
    assert_eq!(code, Some(1));
    assert!(error.contains("pc/a: the program "), "{error}");
}

#[test]
fn a_database_url_in_any_place_is_not_shown() {
    let url = "postgres://u:MADEUP@host/db";
    let server = "127.0.0.1:9";
    for args in [
        &["check", url][..],
        &["check", "u:MADEUP@host/db"],
        &["check", "u:/MADEUP@h/db"],
        &["check", "u:\\MADEUP@h/db"],
        &["check", "u%3AMADEUP%40h/db"],
        &["check", "POSTGRES:/u:MADEUP"],
        &["run", url, "config", "folder"],
        &["run", server, url, "folder"],
        &["run", "--dry-run", server, url, "folder"],
        &["status", server, url, "folder"],
        &["status", server, "config", url],
        &["stop", url],
        &["stop", "u:MADEUP"],
        &["stop", "MADEUP@h:1"],
        &["stop", "u%3AMADEUP%40h"],
        &["stop", "u%3AMADEUP%40[::1]:1"],
        &["stop", "--now", server, url],
        &["switch-on", url],
        &["start", server, url],
        &["reset", url, "session"],
        &["reset", "folder", url],
        &["forget-run", url, "session"],
    ] {
        let output = run(args);
        let mut said = String::from_utf8(output.stdout).unwrap();
        said += &String::from_utf8(output.stderr).unwrap();
        assert!(!said.contains("MADEUP"), "{args:?}: {said}");
        assert!(!output.status.success(), "{args:?}: {said}");
    }
}

#[test]
fn a_bare_word_for_the_server_is_not_shown() {
    for args in [&["stop", "MADEUP"][..], &["switch-on", "MADEUP"]] {
        let output = run(args);
        let mut said = String::from_utf8(output.stdout).unwrap();
        said += &String::from_utf8(output.stderr).unwrap();
        assert!(!said.contains("MADEUP"), "{args:?}: {said}");
        assert!(
            said.contains("the server argument is not an address"),
            "{said}"
        );
    }
}

//! A database URL in the wrong place: no program output may show its password.

#[cfg(unix)]
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
#[cfg(unix)]
use std::process::Stdio;
use std::process::{Command, Output};

use crewlog::Snapshot;
use harbormaster::backup;

const PROGRAM: &str = env!("CARGO_BIN_EXE_harbormaster");

const URLS: [&str; 12] = [
    "postgres:/u:MADEUP",
    "postgres://u:MADEUP@127.0.0.1:1/db",
    "postgres:/u:MADEUP@host/db",
    "u:MADEUP@host/db",
    "turso:///x?authToken=MADEUP",
    "host/db?password=MADEUP",
    "u:/MADEUP@h/db",
    "u:\\MADEUP@h/db",
    "u%3AMADEUP%40h/db",
    "POSTGRES:/u:MADEUP",
    "turso:/u:MADEUP",
    "sqlite:u:MADEUP",
];

/// A working directory that holds a backup file and goes away with the test.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let name = format!("hm_secret_{name}_{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let board = Snapshot::default();
        let lines = backup::lines(&board, 5);
        let text: String = lines.map(Result::unwrap).collect();
        std::fs::write(dir.join("board.json"), text).unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(PROGRAM)
            .args(args)
            .current_dir(&self.0)
            .env_remove("HARBORMASTER_ALLOW")
            .output()
            .unwrap()
    }

    fn fails(&self, args: &[&str], code: i32) -> String {
        let out = self.run(args);
        let said = said(&out);
        assert!(!said.contains("MADEUP"), "{args:?}: {said}");
        assert_eq!(out.status.code(), Some(code), "{args:?}: {said}");
        said
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn said(out: &Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout);
    format!("{stdout}{}", String::from_utf8_lossy(&out.stderr))
}

#[test]
fn restore_with_swapped_arguments_gives_their_order() {
    let dir = Dir::new("restore");
    for url in URLS {
        let said = dir.fails(&["restore", url, "board.json"], 1);
        assert!(said.contains("cannot read"), "{said}");
        assert!(said.contains("looks like a database URL"), "{said}");
        let order = "harbormaster restore <file> <database-url>";
        assert!(said.contains(order), "{said}");
    }
    let said = dir.fails(&["restore", "none.json", "turso://:memory:"], 1);
    assert!(said.contains("cannot read none.json: "), "{said}");
}

#[test]
fn backup_with_a_url_for_the_file_gives_the_order() {
    let dir = Dir::new("backup");
    for url in URLS {
        let said = dir.fails(&["backup", "127.0.0.1:1", url], 1);
        // A name in no folder can be written, so the failure is the server's and names no file.
        if url.contains('/') {
            assert!(said.contains("looks like a database URL"), "{said}");
        }
        let order = "harbormaster backup <127.0.0.1:port> <new-file>";
        assert!(said.contains(order), "{said}");
    }
}

#[test]
fn a_url_for_the_server_address_is_not_shown() {
    let dir = Dir::new("address");
    let others = [
        "u:MADEUP",
        "MADEUP@host:1",
        "u%3AMADEUP%40h",
        "u%3AMADEUP%40[::1]:1",
    ];
    for url in URLS.into_iter().chain(others) {
        let asking: [&[&str]; 3] = [
            &["backup", url, "new.json"],
            &["list-repos", url],
            &["set-repo-limit", url, "repo", "1"],
        ];
        for args in asking {
            let said = dir.fails(args, 1);
            assert!(said.contains("cannot reach"), "{said}");
        }
        dir.fails(&["set-repo-limit", "127.0.0.1:1", "repo", url], 2);
        dir.fails(&["turso://:memory:", url], 1);
        dir.fails(&[url, "127.0.0.1:0"], 1);
    }
}

#[test]
fn a_restore_into_a_path_that_looks_like_a_url_shows_none_of_it() {
    let dir = Dir::new("target");
    for url in [
        "turso://u:MADEUP@host/db",
        "turso://u:MADEUP@host/db?mvcc",
        "turso://postgres://u:MADEUP@host/db",
        "turso:///x?u:MADEUP",
        "u:MADEUP@h://x",
        "turso://u:/MADEUP@h/db",
        "u:/MADEUP@h/db",
    ] {
        dir.fails(&["restore", "board.json", url], 1);
    }
}

#[test]
fn a_url_as_an_allowed_range_is_not_shown() {
    let out = Command::new(PROGRAM)
        .args(["turso://:memory:", "127.0.0.1:0"])
        .env("HARBORMASTER_ALLOW", "postgres://u:MADEUP@host/db")
        .output()
        .unwrap();
    let said = said(&out);
    assert!(!said.contains("MADEUP"), "{said}");
    assert!(said.contains("bad CIDR"), "{said}");
}

#[test]
fn a_range_with_a_comma_in_its_password_shows_none_of_it() {
    for allow in ["u:MADE,UP@host/db", "u:MADEUP", "MADEUP"] {
        let out = Command::new(PROGRAM)
            .args(["turso://:memory:", "127.0.0.1:0"])
            .env("HARBORMASTER_ALLOW", allow)
            .output()
            .unwrap();
        let said = said(&out);
        assert!(!said.contains("MADE"), "{allow}: {said}");
        assert!(said.contains("bad CIDR"), "{allow}: {said}");
    }
    let out = Command::new(PROGRAM)
        .args(["turso://:memory:", "127.0.0.1:0"])
        .env("HARBORMASTER_ALLOW", "10.0.0.0/99")
        .output()
        .unwrap();
    let said = said(&out);
    assert!(said.contains("10.0.0.0/99"), "{said}");
}

#[test]
fn a_file_name_with_an_at_sign_and_no_colon_is_shown() {
    let dir = Dir::new("at");
    let said = dir.fails(&["restore", "me@work/none.json", "turso://:memory:"], 1);
    assert!(said.contains("cannot read me@work/none.json: "), "{said}");
}

/// A `:` cannot be in a file name on Windows.
#[cfg(unix)]
#[test]
fn an_existing_file_whose_name_looks_like_a_url_is_not_named() {
    let dir = Dir::new("existing");
    std::fs::write(dir.0.join("u:MADEUP@h"), "").unwrap();
    let said = dir.fails(&["backup", "127.0.0.1:1", "u:MADEUP@h"], 1);
    assert!(said.contains("already exists"), "{said}");
    let said = dir.fails(&["restore", "board.json", "turso://u:MADEUP@h"], 1);
    assert!(said.contains("is an empty file"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_file_in_the_way_whose_name_looks_like_a_url_is_not_named() {
    let dir = Dir::new("in_the_way");
    std::fs::write(dir.0.join("u:MADEUP@h.partial"), "").unwrap();
    let said = dir.fails(&["backup", "127.0.0.1:1", "u:MADEUP@h"], 1);
    assert!(said.contains("another backup"), "{said}");
    std::fs::write(dir.0.join("u:MADEUP@h-wal"), "").unwrap();
    let said = dir.fails(&["restore", "board.json", "turso://u:MADEUP@h"], 1);
    assert!(said.contains("is left from another database"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_running_restore_into_a_path_that_looks_like_a_url_does_not_name_it() {
    let dir = Dir::new("running");
    let building = dir.0.join("u:MADEUP@h.restoring");
    std::fs::create_dir(&building).unwrap();
    let lock = std::fs::File::create(building.join("lock")).unwrap();
    lock.lock().unwrap();
    let said = dir.fails(&["restore", "board.json", "turso://u:MADEUP@h"], 1);
    assert!(said.contains("is running"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_backup_to_a_name_that_looks_like_a_url_does_not_name_it() {
    let dir = Dir::new("backed_up");
    let mut server = Command::new(PROGRAM)
        .args(["turso://:memory:", "127.0.0.1:0"])
        .env_remove("HARBORMASTER_ALLOW")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(server.stderr.take().unwrap());
    // The line about the board comes before the one with the address.
    let mut line = String::new();
    stderr.read_line(&mut line).unwrap();
    line.clear();
    stderr.read_line(&mut line).unwrap();
    let addr = line.trim().rsplit(' ').next().unwrap();
    let out = dir.run(&["backup", addr, "u:MADEUP@h"]);
    let _ = server.kill();
    let _ = server.wait();
    let said = said(&out);
    assert!(out.status.success(), "{said}");
    assert!(said.contains("backed up "), "{said}");
    assert!(!said.contains("MADEUP"), "{said}");
}

#[cfg(unix)]
#[test]
fn the_line_about_the_board_does_not_show_a_path_that_looks_like_a_url() {
    let dir = Dir::new("board_line");
    let mut server = Command::new(PROGRAM)
        .args(["turso://u:MADEUP@h", "127.0.0.1:0"])
        .current_dir(&dir.0)
        .env_remove("HARBORMASTER_ALLOW")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stderr = BufReader::new(server.stderr.take().unwrap());
    stderr.read_line(&mut line).unwrap();
    let _ = server.kill();
    let _ = server.wait();
    assert!(!line.contains("MADEUP"), "{line}");
    assert!(line.contains("made a new, empty board in "), "{line}");
    assert!(line.contains("looks like a database URL"), "{line}");
}

/// The check is written out in three crates, so that none has to make it public.
#[test]
fn the_copies_of_the_password_check_are_the_same() {
    let copy = |file: &str| {
        let crates = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
        let text = std::fs::read_to_string(format!("{crates}/{file}")).unwrap();
        let text = text.replace("\r\n", "\n");
        let start = text.find("fn may_hold_password(").expect(file);
        let length = text[start..].find("\n}\n").expect(file);
        text[start..start + length].to_owned()
    };
    let first = copy("crewlog/src/db.rs");
    for file in ["harbormaster/src/commands.rs", "waker/src/main.rs"] {
        assert_eq!(copy(file), first, "{file}");
    }
}

//! A database URL in the wrong place: no program output may show its password.

use std::path::PathBuf;
use std::process::{Command, Output};

use crewlog::Snapshot;
use harbormaster::backup;

const PROGRAM: &str = env!("CARGO_BIN_EXE_harbormaster");

const URLS: [&str; 6] = [
    "postgres:/u:MADEUP",
    "postgres://u:MADEUP@127.0.0.1:1/db",
    "postgres:/u:MADEUP@host/db",
    "u:MADEUP@host/db",
    "turso:///x?authToken=MADEUP",
    "host/db?password=MADEUP",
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
        assert!(said.contains("looks like a database URL"), "{said}");
        let order = "harbormaster backup <127.0.0.1:port> <new-file>";
        assert!(said.contains(order), "{said}");
    }
}

#[test]
fn a_url_for_the_server_address_is_not_shown() {
    let dir = Dir::new("address");
    for url in URLS.into_iter().chain(["u:MADEUP", "MADEUP@host:1"]) {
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

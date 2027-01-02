//! A database URL in the wrong place: no program output may show its password.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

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
        // With a valid port, only the mark tells that it is no address.
        "password=MADEUP:7878",
        "MADEUP/x:7878",
        "x?MADEUP:7878",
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

#[test]
fn a_bare_word_for_the_server_address_is_not_shown() {
    let dir = Dir::new("bare");
    dir.fails(&["turso://:memory:", "MADEUP"], 1);
    dir.fails(&["backup", "MADEUP", "new.json"], 1);
    dir.fails(&["list-repos", "MADEUP"], 1);
    dir.fails(&["set-repo-limit", "MADEUP", "repo", "1"], 1);
}

#[test]
fn an_address_is_shown_only_with_a_port_that_can_be_one() {
    let dir = Dir::new("ports");
    for (address, shown) in [
        ("127.0.0.1:1", true),
        ("127.0.0.1:65535", true),
        ("127.0.0.1:65536", false),
    ] {
        let said = dir.fails(&["list-repos", address], 1);
        assert_eq!(said.contains(address), shown, "{said}");
    }
}

#[test]
fn an_allowed_entry_is_shown_only_if_it_starts_with_an_address() {
    for (entry, shown) in [
        ("deadbeef12", false),
        ("10.0.0.0/deadbeef", false),
        ("10.0.0.0/99", true),
        ("8.8.8.0/24", true),
    ] {
        let out = Command::new(PROGRAM)
            .args(["turso://:memory:", "127.0.0.1:0"])
            .env("HARBORMASTER_ALLOW", entry)
            .output()
            .unwrap();
        let said = said(&out);
        assert!(said.contains("bad CIDR"), "{said}");
        assert_eq!(said.contains(entry), shown, "{said}");
    }
}

/// A server on a board in memory, which goes away with the test.
struct Server(Child, String);

impl Server {
    fn start() -> Self {
        let mut child = Command::new(PROGRAM)
            .args(["turso://:memory:", "127.0.0.1:0"])
            .env_remove("HARBORMASTER_ALLOW")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        // The line about the board comes before the one with the address.
        let mut line = String::new();
        stderr.read_line(&mut line).unwrap();
        line.clear();
        stderr.read_line(&mut line).unwrap();
        let addr = line.trim().rsplit(' ').next().unwrap().to_owned();
        Self(child, addr)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_repo_name_that_looks_like_a_part_of_a_url_gets_no_limit() {
    let dir = Dir::new("repo");
    let server = Server::start();
    let addr = server.1.as_str();
    for repo in ["crew:MADEUP@db/crew", "postgres:/crew:MADEUP@db/crew"] {
        let said = dir.fails(&["set-repo-limit", addr, repo, "1"], 1);
        assert!(
            said.contains("looks like a part of a database URL"),
            "{said}"
        );
    }
    let list = said(&dir.run(&["list-repos", addr]));
    assert!(list.contains("no repo has a limit"), "{list}");
    for repo in ["git@github.com:org/web", "org/web"] {
        let out = dir.run(&["set-repo-limit", addr, repo, "1"]);
        assert!(out.status.success(), "{repo}: {}", said(&out));
    }
}

#[test]
fn a_bad_repo_name_that_is_there_can_be_changed_and_removed() {
    let dir = Dir::new("bad_repo");
    let server = Server::start();
    let addr = server.1.as_str();
    let repo = "crew:MADEUP@db/crew";
    let mut wire = TcpStream::connect(addr).unwrap();
    let request = format!(r#"{{"op":"set_repo_limit","repo":"{repo}","limit":1}}"#);
    writeln!(wire, "{request}").unwrap();
    let mut reply = String::new();
    BufReader::new(wire).read_line(&mut reply).unwrap();
    assert!(reply.contains(r#""ok":true"#), "{reply}");
    for limit in ["2", "none"] {
        let out = dir.run(&["set-repo-limit", addr, repo, limit]);
        assert!(out.status.success(), "{limit}: {}", said(&out));
    }
    let list = said(&dir.run(&["list-repos", addr]));
    assert!(list.contains("no repo has a limit"), "{list}");
}

#[test]
fn no_limit_is_taken_for_a_repo_name_that_is_not_there() {
    let dir = Dir::new("none_repo");
    let server = Server::start();
    let addr = server.1.as_str();
    let out = dir.run(&["set-repo-limit", addr, "crew:MADEUP@db/crew", "none"]);
    assert!(out.status.success(), "{}", said(&out));
}

#[test]
fn a_restore_refused_before_it_starts_shows_none_of_the_url() {
    let dir = Dir::new("refused");
    for (url, why) in [
        ("turso://?authToken=MADEUP", "has no database path"),
        (
            "turso://./?password=MADEUP",
            "names a directory, not a database file",
        ),
    ] {
        let said = dir.fails(&["restore", "board.json", url], 1);
        assert!(said.contains(why), "{said}");
    }
}

#[cfg(unix)]
#[test]
fn a_backup_in_a_folder_that_cannot_be_synced_does_not_name_it() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Dir::new("unsynced");
    let server = Server::start();
    let folder = dir.0.join("wo");
    std::fs::create_dir(&folder).unwrap();
    let mode = |mode| {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    // Files can be made in it, but it cannot be opened to be synced.
    mode(0o300);
    if std::fs::File::open(&folder).is_ok() {
        mode(0o700);
        eprintln!("skipping: this user can read a folder without the right to");
        return;
    }
    let out = dir.run(&["backup", &server.1, "wo/u:MADEUP@h"]);
    mode(0o700);
    let said = said(&out);
    assert!(!said.contains("MADEUP"), "{said}");
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("looks like a database URL"), "{said}");
    assert!(said.contains("its directory could not be synced"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_refused_work_folder_or_lock_shows_no_password_of_its_path() {
    let dir = Dir::new("links");
    let work = dir.0.join("u:MADEUP@h.restoring");
    let restore = ["restore", "board.json", "turso://u:MADEUP@h"];
    std::os::unix::fs::symlink("elsewhere", &work).unwrap();
    let said = dir.fails(&restore, 1);
    assert!(said.contains("is a link or a file"), "{said}");
    std::fs::remove_file(&work).unwrap();
    std::fs::create_dir(&work).unwrap();
    std::os::unix::fs::symlink("elsewhere", work.join("lock")).unwrap();
    let said = dir.fails(&restore, 1);
    assert!(said.contains("is a link; move it away first"), "{said}");
}

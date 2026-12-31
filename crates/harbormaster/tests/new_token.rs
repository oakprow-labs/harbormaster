//! `harbormaster new-token`, and the server program with `HARBORMASTER_TOKENS`.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

const PROGRAM: &str = env!("CARGO_BIN_EXE_harbormaster");
const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("hm_token_{}_{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    fn url(&self) -> String {
        format!("turso://{}", self.file("crew.db"))
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn command(args: &[&str]) -> Command {
    let mut command = Command::new(PROGRAM);
    command.args(args).env_remove("HARBORMASTER_TOKENS");
    command
}

fn new_token(machine: &str, file: &str) -> Output {
    command(&["new-token", machine, file]).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn is_hex_64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The entry and the token of a run that must succeed.
fn made(machine: &str, file: &str) -> (String, String) {
    let out = new_token(machine, file);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), "");
    let written = std::fs::read_to_string(file).unwrap();
    let token = written.strip_suffix('\n').unwrap().to_owned();
    assert!(is_hex_64(&token), "{token:?}");
    let entry = text(&out.stdout).strip_suffix('\n').unwrap().to_owned();
    let hash = entry.strip_prefix(&format!("{machine}=")).unwrap();
    assert!(is_hex_64(hash), "{entry:?}");
    assert!(!entry.contains(&token));
    (entry, token)
}

#[test]
fn each_new_token_is_another_one_and_only_its_hash_is_shown() {
    let dir = Dir::new();
    let (first, one) = made("pc", &dir.file("one"));
    let (second, two) = made("pc", &dir.file("two"));
    assert_ne!(one, two);
    assert_ne!(first, second);
}

/// Also with a umask that takes nothing away.
#[cfg(unix)]
#[test]
fn the_file_of_a_token_is_for_its_owner_alone() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Dir::new();
    let file = dir.file("token");
    let out = Command::new("sh")
        .args([
            "-c",
            "umask 000 && exec \"$0\" new-token pc \"$1\"",
            PROGRAM,
            &file,
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn a_file_that_is_there_is_not_overwritten() {
    let dir = Dir::new();
    let file = dir.file("token");
    std::fs::write(&file, "kept").unwrap();
    let out = new_token("pc", &file);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("already exists"), "{out:?}");
    assert!(out.stdout.is_empty());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "kept");
}

#[cfg(unix)]
#[test]
fn a_link_is_not_followed() {
    let dir = Dir::new();
    let (link, target) = (dir.file("token"), dir.file("elsewhere"));
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let out = new_token("pc", &link);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!PathBuf::from(&target).exists());
}

#[test]
fn a_name_no_list_takes_makes_no_file() {
    let dir = Dir::new();
    let file = dir.file("token");
    for name in ["", "a/b", "a=b", "a,b", "a b", "harbormaster", "person"] {
        let out = new_token(name, &file);
        assert_eq!(out.status.code(), Some(1), "{name:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        assert!(!PathBuf::from(&file).exists(), "{name:?}");
    }
}

/// A token whose hash nobody saw is of no use, and would be in the way of the next try.
#[cfg(target_os = "linux")]
#[test]
fn a_token_whose_entry_cannot_be_printed_is_removed() {
    let dir = Dir::new();
    let file = dir.file("token");
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let out = command(&["new-token", "pc", &file])
        .stdout(full)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!PathBuf::from(&file).exists());
}

#[test]
fn new_token_takes_a_name_and_a_file() {
    for args in [
        &["new-token"][..],
        &["new-token", "pc"],
        &["new-token", "pc", "a", "b"],
    ] {
        let out = command(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let said = text(&out.stderr);
        assert!(
            said.contains("harbormaster new-token <machine> <new-file>"),
            "{said}"
        );
    }
}

struct Server {
    child: Child,
    said: BufReader<std::process::ChildStderr>,
    addr: String,
}

impl Server {
    fn start(url: &str, tokens: Option<&str>) -> Self {
        let mut command = command(&[url, "127.0.0.1:0"]);
        if let Some(list) = tokens {
            command.env("HARBORMASTER_TOKENS", list);
        }
        let mut child = command.stderr(Stdio::piped()).spawn().unwrap();
        let mut said = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        said.read_line(&mut line).unwrap();
        assert!(line.contains("listening"), "{line:?}");
        let addr = line.trim().rsplit(' ').next().unwrap().to_owned();
        Self { child, said, addr }
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.said.read_line(&mut line).unwrap();
        line
    }

    /// Stops the server and returns what else it printed.
    fn rest(mut self) -> String {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        let mut rest = String::new();
        self.said.read_to_string(&mut rest).unwrap();
        rest
    }

    fn ask(&self, lines: &[Value]) -> Vec<Value> {
        let mut socket = TcpStream::connect(&self.addr).unwrap();
        let limit = Some(Duration::from_secs(20));
        socket.set_read_timeout(limit).unwrap();
        for line in lines {
            socket.write_all(format!("{line}\n").as_bytes()).unwrap();
        }
        let replies = BufReader::new(socket).lines().take(lines.len());
        replies
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_server_takes_the_token_of_a_printed_entry() {
    let dir = Dir::new();
    let (entry, token) = made("pc", &dir.file("token"));
    let mut server = Server::start(&dir.url(), Some(&entry));
    let line = server.line();
    assert!(line.contains("tokens are on"), "{line:?}");
    let hello = json!({"op":"authenticate","token":token});
    let replies = server.ask(&[hello, json!({"op":"count_notes"})]);
    assert_eq!(replies[0], json!({"ok":true,"machine":"pc"}));
    assert_eq!(replies[1], json!({"count":0}));

    let wrong = token.replace(|c: char| c.is_ascii_digit(), "a");
    let replies = server.ask(&[json!({"op":"authenticate","token":wrong})]);
    assert_eq!(replies[0]["code"], "unauthorized");
    assert_eq!(server.rest(), "", "nothing about who knocked");
}

#[test]
fn a_server_without_a_list_says_that_tokens_are_off() {
    let dir = Dir::new();
    let mut server = Server::start(&dir.url(), None);
    let line = server.line();
    assert!(line.contains("tokens are off"), "{line:?}");
}

/// Runs a server that must not start, and returns what it said.
fn refused(addr: &str, tokens: &OsStr) -> String {
    let dir = Dir::new();
    let out = command(&[&dir.url(), addr])
        .env("HARBORMASTER_TOKENS", tokens)
        .env_remove("HARBORMASTER_ALLOW")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    text(&out.stderr)
}

#[test]
fn a_server_does_not_start_on_an_empty_or_broken_list() {
    for list in [
        "".to_owned(),
        " ".to_owned(),
        HASH.to_owned(),
        format!("{HASH}=pc"),
        format!("pc={HASH},hub={HASH}"),
        format!("pc={HASH},"),
    ] {
        let said = refused("127.0.0.1:0", OsStr::new(&list));
        assert!(said.contains("token list"), "{list:?}: {said}");
        assert!(!said.contains("listening"), "{said}");
        assert!(!said.contains(&HASH[..16]), "{said}");
    }
}

#[cfg(unix)]
#[test]
fn a_list_that_is_not_utf_8_is_refused_without_repeating_it() {
    use std::os::unix::ffi::OsStringExt;

    let mut list = format!("pc={HASH}").into_bytes();
    list.push(0xff);
    let list = std::ffi::OsString::from_vec(list);
    let said = refused("127.0.0.1:0", &list);
    assert!(said.contains("not UTF-8"), "{said}");
    assert!(!said.contains(&HASH[..16]), "{said}");
}

/// Without a list the program does not get as far as binding a mesh address.
#[test]
fn a_mesh_address_needs_tokens() {
    let dir = Dir::new();
    let out = command(&[&dir.url(), "10.255.255.254:0"])
        .env("HARBORMASTER_ALLOW", "10.0.0.0/8")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(text(&out.stderr).contains("HARBORMASTER_TOKENS"), "{out:?}");
}

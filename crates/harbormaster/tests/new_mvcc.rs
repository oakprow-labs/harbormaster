//! A server that is cut off while it makes a new MVCC database leaves nothing behind
//! that the next start cannot use (ADR 0084).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let folder =
            std::env::temp_dir().join(format!("harbormaster-new-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn start(&self) -> Server {
        let url = format!("turso://{}?mvcc", self.0.join("crew.db").display());
        let child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
            .args([&url, "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Server(child)
    }

    fn files(&self) -> Vec<(String, u64)> {
        let mut files: Vec<_> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                (name, entry.metadata().unwrap().len())
            })
            .collect();
        files.sort();
        files
    }

    fn has(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server(Child);

impl Server {
    /// All it says until it listens or exits.
    fn says(&mut self) -> String {
        let mut stderr = BufReader::new(self.0.stderr.as_mut().unwrap());
        let mut said = String::new();
        while !said.contains("listening") && stderr.read_line(&mut said).unwrap() > 0 {}
        said
    }

    fn kill(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }

    #[cfg(unix)]
    fn stop(&mut self) {
        let id = self.0.id().to_string();
        assert!(Command::new("kill").arg(&id).status().unwrap().success());
        self.0.wait().unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.kill();
    }
}

fn insert_a_note(said: &str) -> String {
    let addr = said.trim().rsplit(' ').next().unwrap();
    let mut stream = TcpStream::connect(addr).unwrap();
    let note = r#"{"op":"insert_note","id":"n","ts":1,"author":"a","kind":"k","body":"b"}"#;
    writeln!(stream, "{note}").unwrap();
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).unwrap();
    reply.trim().to_owned()
}

/// Cuts off `cuts` first starts, spread over the time a first start takes here, and
/// starts each server again on what the cut left.
fn cut_off_first_starts(tag: &str, cuts: u32, cut: fn(&mut Server)) {
    let mut times: Vec<Duration> = (0..5)
        .map(|_| {
            let folder = Folder::new(tag);
            let began = Instant::now();
            let said = folder.start().says();
            assert!(said.contains("listening"), "{said}");
            began.elapsed()
        })
        .collect();
    times.sort();
    let takes = times[2];

    let mut while_it_was_made = 0;
    for i in 0..cuts {
        let folder = Folder::new(tag);
        let after = takes * i / cuts;
        let mut server = folder.start();
        std::thread::sleep(after);
        cut(&mut server);
        let left = folder.files();
        if folder.has("crew.db.unfinished.db") {
            while_it_was_made += 1;
        }

        let mut again = folder.start();
        let said = again.says();
        assert!(
            said.contains("listening"),
            "cut off {after:?} into a start that takes {takes:?}, with {left:?}: {said}"
        );
        assert_eq!(insert_a_note(&said), r#"{"ok":true}"#);
        assert!(!folder.has("crew.db.unfinished.db"));
    }
    assert!(while_it_was_made > 0, "no cut came while the file was made");
}

#[test]
fn a_server_killed_during_its_first_start_can_start_again() {
    cut_off_first_starts("killed", 60, Server::kill);
}

#[cfg(unix)]
#[test]
fn a_server_stopped_during_its_first_start_can_start_again() {
    cut_off_first_starts("stopped", 60, Server::stop);
}

#[test]
fn of_two_servers_that_make_one_new_database_at_once_one_serves_it() {
    for _ in 0..10 {
        let folder = Folder::new("two");
        let mut servers = [folder.start(), folder.start()];
        let mut said = servers.each_mut().map(Server::says);
        if !said[0].contains("listening") {
            servers.reverse();
            said.reverse();
        }
        assert!(said[0].contains("listening"), "{said:?}");
        assert!(said[1].contains("locked by another process"), "{said:?}");
        assert_eq!(servers[1].0.wait().unwrap().code(), Some(1));
        assert_eq!(insert_a_note(&said[0]), r#"{"ok":true}"#);
    }
}

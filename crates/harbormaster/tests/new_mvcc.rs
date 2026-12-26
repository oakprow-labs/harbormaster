//! A server that is cut off while it makes a new MVCC database leaves nothing behind
//! that the next start cannot use (ADR 0084).

mod hang;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

const CUTS: u32 = 60;
/// A stop takes milliseconds, and at most about 10 seconds while a client is busy.
const LIMIT: Duration = Duration::from_secs(60);

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let folder =
            std::env::temp_dir().join(format!("harbormaster-new-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    /// The server is given `link.db`, which leads to the database that is still to be made.
    #[cfg(unix)]
    fn with_link(tag: &str) -> Self {
        let folder = Self::new(tag);
        std::os::unix::fs::symlink("crew.db", folder.0.join("link.db")).unwrap();
        folder
    }

    fn start(&self) -> Server {
        let link = self.0.join("link.db");
        let path = if link.is_symlink() {
            link
        } else {
            self.0.join("crew.db")
        };
        let url = format!("turso://{}?mvcc", path.display());
        let child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
            .args([&url, "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Server {
            child,
            said: String::new(),
            which: "a server".to_owned(),
        }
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

struct Server {
    child: Child,
    said: String,
    /// Which start of the test this is, for the message when it hangs.
    which: String,
}

impl Server {
    /// Does something that waits for the server. When that takes longer than `LIMIT`, the
    /// server is killed, which ends the wait, and the test fails with what it was doing.
    fn in_time<T>(&mut self, what: &str, wait: impl FnOnce(&mut Self) -> T) -> T {
        let id = self.child.id();
        let (done, waiting) = channel::<()>();
        let watch = std::thread::spawn(move || {
            let late = waiting.recv_timeout(LIMIT) == Err(RecvTimeoutError::Timeout);
            late.then(|| {
                let threads = hang::report(id);
                kill_by_id(id);
                threads
            })
        });
        let result = wait(self);
        drop(done);
        if let Some(threads) = watch.join().unwrap() {
            let stderr = self.child.stderr.as_mut().unwrap();
            let _ = stderr.read_to_string(&mut self.said);
            panic!(
                "{}: {what} took longer than {LIMIT:?}. It said: {:?}\n{threads}",
                self.which, self.said
            );
        }
        result
    }

    /// All it says until it listens or exits.
    fn says(&mut self) -> String {
        self.in_time("the start", |server| {
            let mut stderr = BufReader::new(server.child.stderr.as_mut().unwrap());
            let said = &mut server.said;
            while !said.contains("listening") && stderr.read_line(said).unwrap() > 0 {}
        });
        self.said.clone()
    }

    fn exit(&mut self) -> ExitStatus {
        self.in_time("the exit", |server| server.child.wait().unwrap())
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    #[cfg(unix)]
    fn stop(&mut self) {
        let id = self.child.id().to_string();
        assert!(Command::new("kill").arg(&id).status().unwrap().success());
        self.exit();
    }

    fn insert_a_note(&mut self) -> String {
        let addr = self.said.trim().rsplit(' ').next().unwrap().to_owned();
        let reply = self.in_time("the reply to a note", |_| insert_a_note(&addr));
        reply.unwrap()
    }
}

fn kill_by_id(id: u32) {
    let id = id.to_string();
    #[cfg(unix)]
    let _ = Command::new("kill").args(["-KILL", &id]).status();
    #[cfg(windows)]
    let _ = Command::new("taskkill").args(["/F", "/PID", &id]).status();
}

impl Drop for Server {
    fn drop(&mut self) {
        self.kill();
    }
}

fn insert_a_note(addr: &str) -> std::io::Result<String> {
    let mut stream = TcpStream::connect(addr)?;
    let note = r#"{"op":"insert_note","id":"n","ts":1,"author":"a","kind":"k","body":"b"}"#;
    writeln!(stream, "{note}")?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    Ok(reply.trim().to_owned())
}

/// How long a first start takes here, until the server listens.
fn first_start(tag: &str) -> Duration {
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
    times[2]
}

/// Cuts off 60 first starts, spread over the time one takes here, and starts each
/// server again on what the cut left.
fn cut_off_first_starts(tag: &str, new: fn(&str) -> Folder, cut: fn(&mut Server)) {
    let takes = first_start(tag);
    let mut while_it_was_made = 0;
    for i in 0..CUTS {
        let folder = new(tag);
        let after = takes * i / CUTS;
        let mut server = folder.start();
        server.which = format!("cut {i} of {CUTS}, {after:?} into a start that takes {takes:?}");
        std::thread::sleep(after);
        cut(&mut server);
        let left = folder.files();
        if folder.has("crew.db.unfinished.db") {
            while_it_was_made += 1;
        }

        let mut again = folder.start();
        again.which = format!("the start after {}", server.which);
        let said = again.says();
        assert!(
            said.contains("listening"),
            "cut off {after:?} into a start that takes {takes:?}, with {left:?}: {said}"
        );
        assert_eq!(again.insert_a_note(), r#"{"ok":true}"#);
        assert!(!folder.has("crew.db.unfinished.db"));
    }
    assert!(while_it_was_made > 0, "no cut came while the file was made");
}

#[test]
fn a_server_killed_during_its_first_start_can_start_again() {
    cut_off_first_starts("killed", Folder::new, Server::kill);
}

#[cfg(unix)]
#[test]
fn a_server_killed_while_it_makes_a_database_behind_a_link_can_start_again() {
    cut_off_first_starts("link", Folder::with_link, Server::kill);
}

#[cfg(unix)]
#[test]
fn a_server_stopped_during_its_first_start_can_start_again() {
    cut_off_first_starts("stopped", Folder::new, Server::stop);
}

/// An empty file is filled in place, as every version up to `0.2.0-alpha.1` made every
/// new database. A cut can damage it, and then the error must say what to do.
#[test]
fn a_file_damaged_by_a_kill_is_kept_and_the_error_says_what_to_do() {
    let takes = first_start("in-place");
    for i in 0..CUTS {
        let folder = Folder::new("in-place");
        std::fs::write(folder.0.join("crew.db"), "").unwrap();
        let mut server = folder.start();
        std::thread::sleep(takes * i / CUTS);
        server.kill();

        // The first of the two starts changes the files, so the second is a case of its own.
        for start in 0..2 {
            let mut again = folder.start();
            let said = again.says();
            if said.contains("listening") {
                assert_eq!(start, 0, "a file that was damaged opened: {said}");
                break;
            }
            assert!(said.contains("holds no notes or tasks. Delete "), "{said}");
            assert_eq!(again.exit().code(), Some(1));
            assert!(folder.has("crew.db"));
        }
    }
}

/// Starts two servers on one database at the same time.
fn assert_that_one_of_two_serves(folder: &Folder) {
    let mut servers = [folder.start(), folder.start()];
    let mut said = servers.each_mut().map(Server::says);
    if !said[0].contains("listening") {
        servers.reverse();
        said.reverse();
    }
    assert!(said[0].contains("listening"), "{said:?}");
    assert!(said[1].contains("locked by another process"), "{said:?}");
    assert_eq!(servers[1].exit().code(), Some(1));
    assert_eq!(servers[0].insert_a_note(), r#"{"ok":true}"#);
}

#[test]
fn of_two_servers_that_make_one_new_database_at_once_one_serves_it() {
    for _ in 0..10 {
        assert_that_one_of_two_serves(&Folder::new("two"));
    }
}

/// Neither can take the lock file then. A directory in its place cannot be opened as a file.
#[test]
fn of_two_servers_beside_a_lock_file_that_cannot_be_opened_one_serves_the_database() {
    for _ in 0..10 {
        let folder = Folder::new("two-stuck");
        assert!(folder.start().says().contains("listening"));
        std::fs::create_dir(folder.0.join("crew.db.unfinished.lock")).unwrap();
        assert_that_one_of_two_serves(&folder);
    }
}

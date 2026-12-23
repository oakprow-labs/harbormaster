//! The program itself, with its real limits.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_harbormaster-dashboard");

struct Running {
    child: Child,
    addr: String,
}

impl Running {
    fn start(server: &str) -> Self {
        let mut child = Command::new(PROGRAM)
            .args([server, "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stderr.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let addr = line
            .trim_end()
            .strip_prefix("harbormaster-dashboard listening on http://")
            .and_then(|rest| rest.strip_suffix('/'))
            .unwrap_or_else(|| panic!("{line}"))
            .to_owned();
        Self { child, addr }
    }

    fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(&self.addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        stream
    }

    /// The head and the body of the reply.
    fn get(&self, path: &str) -> (String, String) {
        let mut stream = self.connect();
        write!(stream, "GET {path} HTTP/1.1\r\nHost: {}\r\n\r\n", self.addr).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        (head.to_owned(), body.to_owned())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs the program to its end. One that serves instead is stopped after 10 seconds, and
/// then has no exit code.
fn run(args: &[&str]) -> Output {
    let mut child = Command::new(PROGRAM)
        .args(args)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        sleep(Duration::from_millis(5));
    }
    let _ = child.kill();
    child.wait_with_output().unwrap()
}

#[test]
fn it_serves_an_empty_page_with_its_style_sheet() {
    let running = Running::start("127.0.0.1:1");
    for path in ["/", "/finished"] {
        let (head, body) = running.get(path);
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert!(head.contains("\r\nContent-Type: text/html; charset=utf-8\r\n"));
        assert!(body.starts_with("<!doctype html>\n<html lang=\"en\">\n"));
        assert!(body.contains("<link rel=\"stylesheet\" href=\"/style.css\">"));
        assert!(body.contains("does not read the board yet"));
        assert!(body.ends_with("</html>\n"));
        for forbidden in ["<script", "style=", "http:", "https:"] {
            assert!(!body.contains(forbidden), "{forbidden}");
        }
    }
    let (head, body) = running.get("/style.css");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.contains("\r\nContent-Type: text/css; charset=utf-8\r\n"));
    assert!(body.contains("body {"));
    for forbidden in ["@import", "url("] {
        assert!(!body.contains(forbidden), "{forbidden}");
    }
}

#[test]
fn the_server_is_never_contacted() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let running = Running::start(&server.local_addr().unwrap().to_string());
    for path in ["/", "/finished", "/style.css", "/nothing"] {
        running.get(path);
    }
    assert_eq!(server.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

/// The real limits: a connection beyond the 32 is served once those that say nothing
/// have used up their 5 seconds.
#[test]
fn silent_connections_hold_the_page_up_for_5_seconds() {
    let running = Running::start("127.0.0.1:1");
    let begun = Instant::now();
    let mut silent: Vec<_> = (0..31).map(|_| running.connect()).collect();
    assert!(running.get("/").0.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(begun.elapsed() < Duration::from_secs(4));

    silent.push(running.connect());
    assert!(running.get("/").0.starts_with("HTTP/1.1 200 OK\r\n"));
    let waited = begun.elapsed();
    assert!(waited >= Duration::from_secs(5), "{waited:?}");
    assert!(waited < Duration::from_secs(10), "{waited:?}");
}

#[test]
fn anything_but_two_addresses_is_refused_with_the_usage() {
    for (args, named) in [
        (&[][..], ""),
        (&["127.0.0.1:7878"], ""),
        (&["127.0.0.1:7878", "127.0.0.1:0", "x"], ""),
        (&["localhost:7878", "127.0.0.1:0"], "\"localhost:7878\""),
        (&["127.0.0.1:7878", "localhost:0"], "\"localhost:0\""),
        (&["127.0.0.1:7878", "127.0.0.1"], "\"127.0.0.1\""),
        (&["127.0.0.1:7878", "8080"], "\"8080\""),
    ] {
        let output = run(args);
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {error}");
        assert!(error.contains("usage: harbormaster-dashboard "), "{error}");
        assert!(error.contains(named), "{error}");
    }
}

#[test]
fn an_address_it_may_not_listen_on_is_refused() {
    for listen in ["0.0.0.0:0", "[::]:0", "192.168.1.1:0"] {
        let output = run(&["127.0.0.1:7878", listen]);
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(1), "{listen}: {error}");
        assert!(error.contains(listen), "{error}");
        assert!(error.contains("not a loopback address"), "{error}");
    }
}

//! The program itself, with its real limits.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Output, Stdio};
use std::thread::{sleep, spawn};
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
fn it_serves_its_style_sheet() {
    let (head, body) = Running::start("127.0.0.1:1").get("/style.css");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.contains("\r\nContent-Type: text/css; charset=utf-8\r\n"));
    assert!(body.contains("body {"));
    for forbidden in ["@import", "url("] {
        assert!(!body.contains(forbidden), "{forbidden}");
    }
}

/// A server that answers one request and is gone.
fn server_for_one_request(reply: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = String::new();
        BufReader::new(&stream).read_line(&mut request).unwrap();
        assert_eq!(request, "{\"op\":\"list_tasks\"}\n");
        stream.write_all(reply.as_bytes()).unwrap();
    });
    addr
}

#[test]
fn it_shows_the_board_and_then_that_the_server_is_away() {
    let server = server_for_one_request(
        "{\"tasks\":[{\"id\":\"t1\",\"title\":\"<b>Fix</b>\",\"state\":\"open\",\
         \"owner\":null,\"version\":0,\"lease_until\":null}]}\n",
    );
    let running = Running::start(&server);
    let task = "<strong><bdi>&lt;b&gt;Fix&lt;/b&gt;</bdi></strong> <code><bdi>t1</bdi></code>";
    let (head, body) = running.get("/");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.contains("\r\nContent-Type: text/html; charset=utf-8\r\n"));
    assert!(body.contains(task), "{body}");

    let deadline = Instant::now() + Duration::from_secs(20);
    let (head, body) = loop {
        let (head, body) = running.get("/");
        if !head.starts_with("HTTP/1.1 200 OK\r\n") || Instant::now() > deadline {
            break (head, body);
        }
        sleep(Duration::from_millis(100));
    };
    assert!(
        head.starts_with("HTTP/1.1 503 Service Unavailable\r\n"),
        "{head}"
    );
    assert!(body.contains("Cannot reach the board. This is how it looked at "));
    assert!(body.contains(task), "{body}");
}

/// The real limits: a connection beyond the 32 is served once those that say nothing
/// have used up their 5 seconds. The style sheet needs no server.
#[test]
fn silent_connections_hold_the_page_up_for_5_seconds() {
    let running = Running::start("127.0.0.1:1");
    let begun = Instant::now();
    let mut silent: Vec<_> = (0..31).map(|_| running.connect()).collect();
    assert!(
        running
            .get("/style.css")
            .0
            .starts_with("HTTP/1.1 200 OK\r\n")
    );
    assert!(begun.elapsed() < Duration::from_secs(4));

    silent.push(running.connect());
    assert!(
        running
            .get("/style.css")
            .0
            .starts_with("HTTP/1.1 200 OK\r\n")
    );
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

#[test]
fn a_database_url_for_an_address_is_not_shown() {
    for url in [
        "postgres://u:MADEUP@host/db",
        "u:MADEUP@host:1",
        "u:MADEUP",
        "host?password=MADEUP",
        "u%3AMADEUP%40h",
        "u%3AMADEUP%40[::1]:1",
    ] {
        for args in [[url, "127.0.0.1:0"], ["127.0.0.1:7878", url]] {
            let output = run(&args);
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(!error.contains("MADEUP"), "{error}");
            assert_eq!(output.status.code(), Some(2), "{error}");
            assert!(error.contains("is not an address with a port"), "{error}");
        }
    }
}

/// The errors for `arg` given as the server and as the page's address.
fn refused_in_each_place(arg: &str) -> [(&'static str, String); 2] {
    [
        ("the first argument", [arg, "127.0.0.1:0"]),
        ("the second argument", ["127.0.0.1:7878", arg]),
    ]
    .map(|(place, args)| {
        let output = run(&args);
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {error}");
        (place, error)
    })
}

#[test]
fn only_an_ip_address_a_port_or_both_are_quoted() {
    for arg in [
        "MADEUP",
        "crew:MADEUP",
        "MADEUP:7878",
        "localhost",
        "127.0.0.1:65536",
        "localhost:65536",
        "localhost:+80",
        "65536",
        "+65535",
    ] {
        for (place, error) in refused_in_each_place(arg) {
            assert!(!error.contains(arg), "{error}");
            let told = format!("{place} is not an address with a port, such as 127.0.0.1:7878");
            assert!(error.contains(&told), "{error}");
        }
    }
    for arg in ["65535", "localhost:65535", "127.0.0.1", "::1"] {
        for (_, error) in refused_in_each_place(arg) {
            let told = format!("\"{arg}\" is not an address with a port");
            assert!(error.contains(&told), "{error}");
        }
    }
}

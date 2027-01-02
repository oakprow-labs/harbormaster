use std::io::BufRead;
use std::net::IpAddr;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crewlog::{Error, Store, connect};
use harbormaster::{Access, Server, WriterQueue};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

async fn queue() -> WriterQueue {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    WriterQueue::new(Arc::new(db))
}

#[test]
fn a_cidr_matches_exactly_its_range() {
    let a = Access::default().allow("10.1.2.0/24").unwrap();
    assert!(a.permits(ip("10.1.2.0")));
    assert!(a.permits(ip("10.1.2.255")));
    assert!(!a.permits(ip("10.1.3.0")));
    assert!(!a.permits(ip("10.1.1.255")));
    let single = Access::default().allow("192.168.0.7/32").unwrap();
    assert!(single.permits(ip("192.168.0.7")));
    assert!(!single.permits(ip("192.168.0.8")));
}

#[test]
fn the_mesh_range_100_64_0_0_10_and_ipv6_private_ranges_work() {
    let a = Access::default()
        .allow("100.64.0.0/10")
        .unwrap()
        .allow("fd00::/8")
        .unwrap();
    assert!(a.permits(ip("100.127.255.255")));
    assert!(!a.permits(ip("100.128.0.0")));
    assert!(a.permits(ip("fd12::1")));
    assert!(!a.permits(ip("fe80::1")));
    assert!(
        !a.permits(ip("10.0.0.1")),
        "families never match each other"
    );
}

#[test]
fn an_allowlist_may_only_name_private_ranges() {
    for ok in [
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "100.64.0.0/10",
        "fc00::/7",
        "127.0.0.0/8",
        "::1/128",
    ] {
        assert!(Access::default().allow(ok).is_ok(), "{ok}");
    }
    for bad in [
        "0.0.0.0/0",
        "::/0",
        "8.8.8.0/24",
        "172.32.0.0/12",
        "100.0.0.0/8",
        "11.0.0.0/8",
        "2001:db8::/32",
    ] {
        assert!(
            Access::default().allow(bad).is_err(),
            "{bad} reaches beyond private space"
        );
    }
}

#[test]
fn malformed_cidrs_are_refused() {
    for bad in [
        "",
        "10.0.0.0",
        "10.0.0.0/33",
        "10.0.0.0/-1",
        "10.0.0.0/x",
        "nope/8",
        "fd00::/129",
        "10.0.0.0/8/8",
    ] {
        assert!(Access::default().allow(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn an_empty_allowlist_permits_everyone_who_can_reach_the_listener() {
    assert!(Access::default().permits(ip("127.0.0.1")));
    assert!(Access::default().is_open());
    assert!(!Access::default().allow("10.0.0.0/8").unwrap().is_open());
}

#[tokio::test]
async fn a_wildcard_or_public_bind_is_refused_even_with_an_allowlist() {
    let access = Access::default().allow("10.0.0.0/8").unwrap();
    for addr in ["0.0.0.0:0", "[::]:0", "8.8.8.8:7878"] {
        let e = Server::bind_with(addr, queue().await, access.clone())
            .await
            .map(|_| ())
            .unwrap_err();
        assert!(matches!(e, Error::Config(_)), "{addr}: {e:?}");
    }
}

#[tokio::test]
async fn a_private_non_loopback_bind_needs_an_allowlist() {
    let e = Server::bind_with("10.255.255.254:0", queue().await, Access::default())
        .await
        .map(|_| ())
        .unwrap_err();
    assert!(matches!(e, Error::Config(_)), "{e:?}");
}

#[tokio::test]
async fn bind_stays_loopback_only() {
    let e = Server::bind("10.255.255.254:0", queue().await)
        .await
        .map(|_| ())
        .unwrap_err();
    assert!(matches!(e, Error::Config(_)), "{e:?}");
}

async fn first_reply(addr: std::net::SocketAddr) -> Option<String> {
    let s = TcpStream::connect(addr).await.ok()?;
    let (r, mut w) = s.into_split();
    w.write_all(b"{\"op\":\"count_notes\"}\n").await.ok()?;
    let mut line = String::new();
    let n = tokio::time::timeout(
        Duration::from_secs(3),
        BufReader::new(r).read_line(&mut line),
    )
    .await
    .ok()?
    .ok()?;
    (n > 0).then_some(line)
}

#[tokio::test]
async fn a_peer_outside_the_allowlist_is_dropped_and_one_inside_is_served() {
    let outside = Access::default().allow("10.0.0.0/8").unwrap();
    let server = Server::bind_with("127.0.0.1:0", queue().await, outside)
        .await
        .unwrap();
    let addr = server.local_addr();
    let serving = tokio::spawn(server.serve());
    assert_eq!(
        first_reply(addr).await,
        None,
        "loopback is not on this list"
    );
    assert!(!serving.is_finished(), "a refused peer ended the server");

    let inside = Access::default().allow("127.0.0.0/8").unwrap();
    let server = Server::bind_with("127.0.0.1:0", queue().await, inside)
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    assert!(first_reply(addr).await.unwrap().contains("count"));
}

/// Runs the server until it says that it listens or exits by itself, and returns what it
/// said and its own exit status (`None` if it was listening and had to be stopped).
fn run_binary(addr: &str, allow: Option<&str>) -> (String, Option<ExitStatus>) {
    let db = std::env::temp_dir().join(format!(
        "hm-access-{}-{}.db",
        std::process::id(),
        addr.len()
    ));
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_harbormaster"));
    cmd.arg(format!("turso://{}", db.display())).arg(addr);
    if let Some(a) = allow {
        cmd.env("HARBORMASTER_ALLOW", a);
    }
    let mut child = cmd.stderr(Stdio::piped()).spawn().unwrap();
    let stderr = std::io::BufReader::new(child.stderr.take().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in stderr.lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut said = String::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => {
                said.push_str(&line);
                said.push('\n');
                if line.contains("listening") {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    return (said, None);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return (said, Some(child.wait().unwrap()));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("the server neither listened nor exited in 60 s, and said: {said:?}");
            }
        }
    }
}

#[test]
fn the_binary_refuses_a_bad_allowlist_and_a_mesh_bind_without_one() {
    for (addr, allow, why) in [
        ("127.0.0.1:0", Some("8.8.8.0/24"), "bad CIDR"),
        ("10.255.255.254:0", None, "name the peers"),
        ("0.0.0.0:0", Some("10.0.0.0/8"), "not a loopback or private"),
    ] {
        let (said, status) = run_binary(addr, allow);
        assert!(said.contains(why), "{addr} {allow:?}: {said:?}");
        assert_eq!(
            status.and_then(|s| s.code()),
            Some(1),
            "{addr} {allow:?}: {said:?}"
        );
    }
    let (said, status) = run_binary("127.0.0.1:0", Some("127.0.0.0/8, 10.0.0.0/8"));
    assert!(said.contains("listening"), "{said:?}");
    assert!(status.is_none(), "{status:?}, {said:?}");
}

/// The eight ranges of docs/RUNBOOK.md section 2: the range, and the range one bit wider.
const RANGES: [(&str, &str); 8] = [
    ("127.0.0.0/8", "126.0.0.0/7"),
    ("10.0.0.0/8", "10.0.0.0/7"),
    ("172.16.0.0/12", "172.0.0.0/11"),
    ("192.168.0.0/16", "192.168.0.0/15"),
    ("100.64.0.0/10", "100.0.0.0/9"),
    ("::1/128", "::/127"),
    ("fc00::/7", "fc00::/6"),
    ("fe80::/10", "fe80::/9"),
];

#[test]
fn each_private_range_is_allowed_whole_and_refused_one_bit_wider() {
    for (range, wider) in RANGES {
        assert!(Access::default().allow(range).is_ok(), "{range}");
        assert!(Access::default().allow(wider).is_err(), "{wider}");
    }
}

/// With an empty allowlist a bind is refused before any socket is made, and the reason tells
/// whether the address counts as private.
async fn refusal(ip: &str) -> String {
    let addr = std::net::SocketAddr::new(self::ip(ip), 0).to_string();
    let e = Server::bind_with(&addr, queue().await, Access::default())
        .await
        .map(|_| ())
        .unwrap_err();
    assert!(matches!(e, Error::Config(_)), "{addr}: {e:?}");
    e.to_string()
}

#[tokio::test]
async fn a_bind_tells_each_private_range_from_the_addresses_beside_it() {
    // The first and last address of each range that is not loopback.
    for inside in [
        "10.0.0.0",
        "10.255.255.255",
        "172.16.0.0",
        "172.31.255.255",
        "192.168.0.0",
        "192.168.255.255",
        "100.64.0.0",
        "100.127.255.255",
        "fc00::",
        "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        "fe80::",
        "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
    ] {
        let said = refusal(inside).await;
        assert!(said.contains("name the peers"), "{inside}: {said}");
    }
    // The addresses just before and after each range.
    for outside in [
        "126.255.255.255",
        "128.0.0.0",
        "9.255.255.255",
        "11.0.0.0",
        "172.15.255.255",
        "172.32.0.0",
        "192.167.255.255",
        "192.169.0.0",
        "100.63.255.255",
        "100.128.0.0",
        "::2",
        "fbff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        "fe00::",
        "fe7f:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        "fec0::",
    ] {
        let said = refusal(outside).await;
        assert!(
            said.contains("not a loopback or private"),
            "{outside}: {said}"
        );
    }
}

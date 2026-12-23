use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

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
    tokio::spawn(server.serve());
    assert_eq!(
        first_reply(addr).await,
        None,
        "loopback is not on this list"
    );

    let inside = Access::default().allow("127.0.0.0/8").unwrap();
    let server = Server::bind_with("127.0.0.1:0", queue().await, inside)
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    assert!(first_reply(addr).await.unwrap().contains("count"));
}

/// Runs the binary until it exits or starts to serve, and returns what it printed
/// and, if it exited, its exit code.
fn run_binary(addr: &str, allow: Option<&str>) -> (String, Option<i32>) {
    use std::io::{BufRead, BufReader};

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
    let mut child = cmd.stderr(std::process::Stdio::piped()).spawn().unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let (done, said) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut log = String::new();
        while stderr.read_line(&mut log).unwrap() > 0 && !log.contains("listening") {}
        done.send(log)
    });
    let said = said.recv_timeout(Duration::from_secs(120));
    let serves = said.as_ref().map_or(true, |log| log.contains("listening"));
    if serves {
        let _ = child.kill();
    }
    let status = child.wait().unwrap();
    let log = said.expect("the binary neither exited nor started to serve");
    (log, if serves { None } else { status.code() })
}

#[test]
fn the_binary_refuses_a_bad_allowlist_and_a_mesh_bind_without_one() {
    for (addr, allow, reason) in [
        ("127.0.0.1:0", Some("8.8.8.0/24"), "bad CIDR"),
        ("10.255.255.254:0", None, "name the peers"),
        ("0.0.0.0:0", Some("10.0.0.0/8"), "not a loopback or private"),
    ] {
        let (log, code) = run_binary(addr, allow);
        assert!(log.contains(reason), "{log}");
        assert_eq!(code, Some(1), "{log}");
    }
    let (log, code) = run_binary("127.0.0.1:0", Some("127.0.0.0/8, 10.0.0.0/8"));
    assert!(log.contains("listening"), "{log}");
    assert_eq!(code, None);
}

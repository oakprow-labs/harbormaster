//! Which addresses the server may listen on (ADR 0042, ADR 0199). The program includes this
//! file too, to refuse an address before it opens the database: an upgrade cannot be undone.

use std::net::{IpAddr, SocketAddr};

use crewlog::Error;

/// Ranges an allowlist may name: loopback, RFC 1918, the shared address space
/// mesh VPNs use (100.64.0.0/10), and the IPv6 equivalents.
pub(crate) const PRIVATE: [(&str, u8); 8] = [
    ("127.0.0.0", 8),
    ("10.0.0.0", 8),
    ("172.16.0.0", 12),
    ("192.168.0.0", 16),
    ("100.64.0.0", 10),
    ("::1", 128),
    ("fc00::", 7),
    ("fe80::", 10),
];

pub(crate) fn bits(ip: IpAddr) -> (u128, u8, bool) {
    match ip {
        IpAddr::V4(a) => (u128::from(u32::from(a)), 32, false),
        IpAddr::V6(a) => (u128::from(a), 128, true),
    }
}

pub(crate) fn contains(net: IpAddr, prefix: u8, ip: IpAddr) -> bool {
    let ((n, width, n6), (i, _, i6)) = (bits(net), bits(ip));
    if n6 != i6 {
        return false;
    }
    if prefix == 0 {
        return true;
    }
    let shift = u32::from(width - prefix);
    (n >> shift) == (i >> shift)
}

fn is_private(ip: IpAddr) -> bool {
    PRIVATE
        .iter()
        .any(|(net, p)| contains(net.parse().unwrap_or(ip), *p, ip))
}

/// What `addr` resolves to, if the server may listen on all of it. `peers_named` and `tokens`
/// say whether there is an allowlist and a list of tokens.
pub(crate) async fn resolve(
    addr: &str,
    peers_named: bool,
    tokens: bool,
) -> Result<Vec<SocketAddr>, Error> {
    let resolved: Vec<SocketAddr> = tokio::net::lookup_host(addr)
        .await
        .map_err(|e| Error::Config(format!("cannot resolve {addr}: {e}")))?
        .collect();
    if resolved.is_empty() {
        return Err(Error::Config(format!("{addr} resolves to no address")));
    }
    for a in &resolved {
        let ip = a.ip();
        if ip.is_loopback() {
            continue;
        }
        if ip.is_unspecified() || !is_private(ip) {
            return Err(Error::Config(format!(
                "{a} is not a loopback or private address"
            )));
        }
        if !peers_named {
            return Err(Error::Config(format!(
                "{a} is not loopback: name the peers allowed to connect"
            )));
        }
        if !tokens {
            return Err(Error::Config(format!(
                "{a} is not loopback: list the tokens of the machines (HARBORMASTER_TOKENS)"
            )));
        }
    }
    Ok(resolved)
}

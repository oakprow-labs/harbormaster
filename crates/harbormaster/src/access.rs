use std::net::IpAddr;

use crewlog::Error;

use crate::Tokens;

/// Ranges an allowlist may name: loopback, RFC 1918, the shared address space
/// mesh VPNs use (100.64.0.0/10), and the IPv6 equivalents.
const PRIVATE: [(&str, u8); 8] = [
    ("127.0.0.0", 8),
    ("10.0.0.0", 8),
    ("172.16.0.0", 12),
    ("192.168.0.0", 16),
    ("100.64.0.0", 10),
    ("::1", 128),
    ("fc00::", 7),
    ("fe80::", 10),
];

fn bits(ip: IpAddr) -> (u128, u8, bool) {
    match ip {
        IpAddr::V4(a) => (u128::from(u32::from(a)), 32, false),
        IpAddr::V6(a) => (u128::from(a), 128, true),
    }
}

fn contains(net: IpAddr, prefix: u8, ip: IpAddr) -> bool {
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

pub(crate) fn is_private(ip: IpAddr) -> bool {
    PRIVATE
        .iter()
        .any(|(net, p)| contains(net.parse().unwrap_or(ip), *p, ip))
}

/// Who the server serves: which peers, and whether they must show a token. The default
/// serves everyone who can reach the listener, which is safe only on loopback.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Access {
    allowed: Vec<(IpAddr, u8)>,
    tokens: Option<Tokens>,
}

impl Access {
    /// Adds a CIDR range (`10.1.0.0/16`, `fd00::/8`). Only private ranges are
    /// accepted: a range that reaches public address space is refused.
    pub fn allow(mut self, cidr: &str) -> Result<Self, Error> {
        let bad = |why: &str| Error::Config(format!("bad CIDR {cidr:?}: {why}"));
        let (addr, prefix) = cidr
            .split_once('/')
            .ok_or_else(|| bad("expected addr/prefix"))?;
        let ip: IpAddr = addr.parse().map_err(|_| bad("not an address"))?;
        let prefix: u8 = prefix.parse().map_err(|_| bad("prefix is not a number"))?;
        let width = bits(ip).1;
        if prefix > width {
            return Err(bad("prefix is longer than the address"));
        }
        let covered = PRIVATE.iter().any(|(net, p)| {
            net.parse::<IpAddr>()
                .is_ok_and(|net| bits(net).2 == bits(ip).2 && prefix >= *p && contains(net, *p, ip))
        });
        if !covered {
            return Err(bad(
                "only private ranges (10/8, 172.16/12, 192.168/16, 100.64/10, fc00::/7, loopback) may be allowed",
            ));
        }
        self.allowed.push((ip, prefix));
        Ok(self)
    }

    /// Serves a connection only after its first line has shown one of these tokens, and
    /// then writes no name for it but its machine's (ADR 0200).
    pub fn with_tokens(mut self, tokens: Tokens) -> Self {
        self.tokens = Some(tokens);
        self
    }

    pub(crate) fn tokens(&self) -> Option<&Tokens> {
        self.tokens.as_ref()
    }

    /// True when no range was added, so every peer's address is served.
    pub fn is_open(&self) -> bool {
        self.allowed.is_empty()
    }

    /// Whether a peer address is served.
    pub fn permits(&self, ip: IpAddr) -> bool {
        self.is_open() || self.allowed.iter().any(|(net, p)| contains(*net, *p, ip))
    }
}

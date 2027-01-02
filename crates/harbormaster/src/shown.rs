//! What a message may show of an argument, so that none shows a database password. The
//! library and the program each have this module for themselves, as they have `hint`.

/// `addr`, if it has a port and can be no database URL and no part of one.
pub fn address(addr: &str) -> &str {
    let port = addr.rsplit_once(':').map(|(_, port)| port.parse::<u16>());
    if !matches!(port, Some(Ok(_))) || addr.contains(['@', '/', '?', '=']) || addr.contains("%40") {
        "the address given (not host:port, as in 127.0.0.1:7878)"
    } else {
        addr
    }
}

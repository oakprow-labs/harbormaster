//! What a message may show of an argument, so that none shows a database password. The
//! library and the program each have this module for themselves, as they have `hint`.

/// `addr`, if it can be no database URL and no part of one.
pub fn address(addr: &str) -> &str {
    let port = addr.rsplit_once(':').map(|(_, port)| port.parse::<u16>());
    if addr.contains(['@', '/', '?', '='])
        || addr.contains("%40")
        || port.is_some_and(|port| port.is_err())
    {
        "the address given (not host:port, as in 127.0.0.1:7878)"
    } else {
        addr
    }
}

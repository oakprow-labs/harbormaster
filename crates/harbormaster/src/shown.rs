//! What a message may show of an argument, so that none shows a database password. The
//! library and the program each have this module for themselves, as they have `hint`.

/// Whether `text` may have a password in it, so that no message may show it.
pub fn may_hold_password(text: &str) -> bool {
    // A drive such as `C:\` is no user name.
    let text = match text.as_bytes() {
        [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic() => &text[2..],
        _ => text,
    };
    let after_colon = |rest: &str| rest.contains('@') || rest.contains("%40");
    text.contains("://")
        || text.contains('?')
        || text.contains("password=")
        || text.starts_with("postgres:")
        || text.starts_with("postgresql:")
        || text
            .split_once(':')
            .is_some_and(|(_, rest)| after_colon(rest))
}

/// `addr`, if it can be no database URL and no part of one.
pub fn address(addr: &str) -> &str {
    let port = addr.rsplit_once(':').map(|(_, port)| port.parse::<u16>());
    if addr.contains(['@', '/', '?', '=']) || port.is_some_and(|port| port.is_err()) {
        "the address given (not host:port, as in 127.0.0.1:7878)"
    } else {
        addr
    }
}

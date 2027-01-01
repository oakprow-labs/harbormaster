//! The small part of HTTP/1.1 the page needs, as functions on bytes. The connection
//! is closed after one reply, so a request body is never read.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The longest request head accepted, in bytes, with the empty line that ends it.
pub const MAX_HEAD: usize = 8 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    /// The reply has the head `GET` would get, and no body.
    Head,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// `/`
    Board,
    /// `/finished`
    Finished,
    /// `/style.css`
    Style,
}

/// A request the page answers. Nothing else the browser sent is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub method: Method,
    pub route: Route,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    BadRequest,
    NotFound,
    MethodNotAllowed,
    RequestTimeout,
    /// The `Host` header names another site.
    Misdirected,
    HeadTooLarge,
    Unavailable,
    VersionNotSupported,
}

impl Status {
    /// The code and its phrase, as in the first line of a reply.
    pub fn line(self) -> &'static str {
        match self {
            Self::Ok => "200 OK",
            Self::BadRequest => "400 Bad Request",
            Self::NotFound => "404 Not Found",
            Self::MethodNotAllowed => "405 Method Not Allowed",
            Self::RequestTimeout => "408 Request Timeout",
            Self::Misdirected => "421 Misdirected Request",
            Self::HeadTooLarge => "431 Request Header Fields Too Large",
            Self::Unavailable => "503 Service Unavailable",
            Self::VersionNotSupported => "505 HTTP Version Not Supported",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    Html,
    Css,
    Text,
}

impl Content {
    fn media_type(self) -> &'static str {
        match self {
            Self::Html => "text/html; charset=utf-8",
            Self::Css => "text/css; charset=utf-8",
            Self::Text => "text/plain; charset=utf-8",
        }
    }
}

/// Reads the request at the start of `bytes`, all that has arrived so far, for a page
/// that listens on `listen`. `Ok(None)` means the head is not complete yet; an error is
/// the status to refuse with.
///
/// The `Host` header is checked before the method and the path, so a request meant for
/// another site learns nothing about this one.
pub fn parse(bytes: &[u8], listen: IpAddr) -> Result<Option<Request>, Status> {
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n");
    let checked = match end {
        Some(end) => &bytes[..end + 4],
        None => bytes,
    };
    if has_bare_line_break(checked) {
        return Err(Status::BadRequest);
    }
    let Some(end) = end else {
        return if bytes.len() >= MAX_HEAD {
            Err(Status::HeadTooLarge)
        } else {
            Ok(None)
        };
    };
    if end + 4 > MAX_HEAD {
        return Err(Status::HeadTooLarge);
    }

    let head = String::from_utf8_lossy(&bytes[..end]);
    let mut lines = head.split("\r\n");
    let mut words = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(Status::BadRequest);
    };
    if !is_token(method) || target.is_empty() || !target.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Status::BadRequest);
    }
    match version {
        "HTTP/1.1" | "HTTP/1.0" => {}
        other if other.starts_with("HTTP/") => return Err(Status::VersionNotSupported),
        _ => return Err(Status::BadRequest),
    }

    let mut hosts = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(Status::BadRequest)?;
        if !is_token(name) || value.chars().any(|c| c.is_ascii_control() && c != '\t') {
            return Err(Status::BadRequest);
        }
        if name.eq_ignore_ascii_case("host") {
            hosts.push(value.trim_matches([' ', '\t']));
        }
    }
    let [host] = hosts.as_slice() else {
        return Err(Status::BadRequest);
    };
    if !is_own_host(host, listen) {
        return Err(Status::Misdirected);
    }

    let method = match method {
        "GET" => Method::Get,
        "HEAD" => Method::Head,
        _ => return Err(Status::MethodNotAllowed),
    };
    let route = match target {
        "/" => Route::Board,
        "/finished" => Route::Finished,
        "/style.css" => Route::Style,
        _ => return Err(Status::NotFound),
    };
    Ok(Some(Request { method, route }))
}

/// Whether a `Host` value names this page: `localhost`, a loopback address or `listen`
/// itself, with any port, because a tunnel may use another. Any other name could be a
/// foreign site whose DNS entry was pointed here to read the page.
pub fn is_own_host(host: &str, listen: IpAddr) -> bool {
    let (name, port) = match host.rsplit_once(':') {
        Some(split) if !host.ends_with(']') => split,
        _ => (host, ""),
    };
    if !port.is_empty()
        && (!port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err())
    {
        return false;
    }
    let bracketed = name.strip_prefix('[').and_then(|n| n.strip_suffix(']'));
    let ip = match bracketed {
        Some(v6) => v6.parse::<Ipv6Addr>().ok().map(IpAddr::V6),
        None => name.parse::<Ipv4Addr>().ok().map(IpAddr::V4),
    };
    name.eq_ignore_ascii_case("localhost") || ip.is_some_and(|ip| ip.is_loopback() || ip == listen)
}

/// The head of a reply, up to and with the empty line, for a body of `length` bytes.
pub fn response_head(status: Status, content: Content, length: usize) -> String {
    let allow = match status {
        Status::MethodNotAllowed => "Allow: GET, HEAD\r\n",
        _ => "",
    };
    format!(
        "HTTP/1.1 {}\r\n\
         Content-Type: {}\r\n\
         Content-Length: {length}\r\n\
         {allow}\
         Connection: close\r\n\
         Cache-Control: no-store\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'self'; base-uri 'none'; \
         form-action 'none'; frame-ancestors 'none'\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Referrer-Policy: no-referrer\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\n\
         \r\n",
        status.line(),
        content.media_type(),
    )
}

fn has_bare_line_break(bytes: &[u8]) -> bool {
    bytes.iter().enumerate().any(|(i, &byte)| match byte {
        b'\n' => i == 0 || bytes[i - 1] != b'\r',
        // A final '\r' may still be completed by '\n' in the next read.
        b'\r' => matches!(bytes.get(i + 1), Some(next) if *next != b'\n'),
        _ => false,
    })
}

/// A `token` of RFC 9110, section 5.6.2.
fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

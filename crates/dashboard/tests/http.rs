use std::net::IpAddr;

use harbormaster_dashboard::http::{
    Content, MAX_HEAD, Method, Request, Route, Status, is_own_host, parse, response_head,
};

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn read(head: &str) -> Result<Option<Request>, Status> {
    parse(head.as_bytes(), ip("127.0.0.1"))
}

fn first_line(line: &str) -> Result<Option<Request>, Status> {
    read(&format!("{line}\r\nHost: localhost\r\n\r\n"))
}

fn headers(lines: &str) -> Result<Option<Request>, Status> {
    read(&format!("GET / HTTP/1.1\r\n{lines}\r\n"))
}

const BOARD: Result<Option<Request>, Status> = Ok(Some(Request {
    method: Method::Get,
    route: Route::Board,
}));

/// A valid request whose head is exactly `length` bytes long.
fn head_of(length: usize) -> Vec<u8> {
    let start = "GET / HTTP/1.1\r\nHost: localhost\r\nX: ";
    let end = "\r\n\r\n";
    let fill = "a".repeat(length - start.len() - end.len());
    format!("{start}{fill}{end}").into_bytes()
}

#[test]
fn get_and_head_reach_the_three_routes() {
    for (name, method) in [("GET", Method::Get), ("HEAD", Method::Head)] {
        for (path, route) in [
            ("/", Route::Board),
            ("/finished", Route::Finished),
            ("/style.css", Route::Style),
        ] {
            assert_eq!(
                first_line(&format!("{name} {path} HTTP/1.1")),
                Ok(Some(Request { method, route })),
                "{name} {path}"
            );
        }
    }
    assert_eq!(first_line("GET / HTTP/1.0"), BOARD);
}

#[test]
fn any_other_path_is_not_found() {
    for path in [
        "/finished/",
        "/Finished",
        "/?a=b",
        "//",
        "/../",
        "/%2e",
        "*",
        "http://localhost/",
    ] {
        assert_eq!(
            first_line(&format!("GET {path} HTTP/1.1")),
            Err(Status::NotFound),
            "{path}"
        );
    }
}

#[test]
fn any_other_method_is_refused() {
    for method in ["POST", "PUT", "DELETE", "OPTIONS", "TRACE", "get"] {
        assert_eq!(
            first_line(&format!("{method} / HTTP/1.1")),
            Err(Status::MethodNotAllowed),
            "{method}"
        );
    }
}

#[test]
fn a_malformed_first_line_is_a_bad_request() {
    for line in [
        "",
        "GET",
        "GET /",
        "GET  HTTP/1.1",
        "GET  / HTTP/1.1",
        "GET / HTTP/1.1 ",
        " GET / HTTP/1.1",
        "GET\t/ HTTP/1.1",
        "GET /\u{0} HTTP/1.1",
        "GET /\u{e9} HTTP/1.1",
        "G(T / HTTP/1.1",
        "GET / http/1.1",
        "GET / FTP/1.1",
    ] {
        assert_eq!(first_line(line), Err(Status::BadRequest), "{line:?}");
    }
}

#[test]
fn another_http_version_is_named_as_such() {
    assert_eq!(
        first_line("GET / HTTP/1.2"),
        Err(Status::VersionNotSupported)
    );
    assert_eq!(
        read("PRI * HTTP/2.0\r\n\r\n"),
        Err(Status::VersionNotSupported)
    );
}

#[test]
fn a_version_that_is_not_of_http_is_a_bad_request() {
    for version in ["HTTP", "HTTP1.1", "HTTPS/1.1"] {
        let line = format!("GET / {version}");
        assert_eq!(first_line(&line), Err(Status::BadRequest), "{line:?}");
    }
}

/// The marks of a token in RFC 9110, section 5.6.2, and those it leaves out.
#[test]
fn a_method_and_a_header_name_take_the_marks_of_a_token_and_no_others() {
    for mark in '!'..='~' {
        let in_method = first_line(&format!("X{mark}Y / HTTP/1.1"));
        let in_name = headers(&format!("Host: localhost\r\nX{mark}Y: v\r\n"));
        if mark.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(mark) {
            assert_eq!(in_method, Err(Status::MethodNotAllowed), "{mark}");
            assert_eq!(in_name, BOARD, "{mark}");
        } else {
            assert_eq!(in_method, Err(Status::BadRequest), "{mark}");
            // A colon ends the name, and the rest is the value.
            let refused = if mark == ':' {
                BOARD
            } else {
                Err(Status::BadRequest)
            };
            assert_eq!(in_name, refused, "{mark}");
        }
    }
}

#[test]
fn an_unfinished_head_waits_for_more() {
    let whole = "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
    for length in 0..whole.len() {
        assert_eq!(read(&whole[..length]), Ok(None), "{length} bytes");
    }
    assert_eq!(read(whole), BOARD);
}

#[test]
fn what_follows_the_head_is_ignored() {
    assert_eq!(
        read("GET / HTTP/1.1\r\nHost: localhost\r\n\r\nPOST /x\n\u{0}"),
        BOARD
    );
}

#[test]
fn a_head_may_be_8_kib_and_no_longer() {
    let listen = ip("127.0.0.1");
    assert_eq!(MAX_HEAD, 8192);
    assert_eq!(parse(&head_of(8191), listen), BOARD);
    assert_eq!(parse(&head_of(8192), listen), BOARD);
    assert_eq!(parse(&head_of(8193), listen), Err(Status::HeadTooLarge));

    let unfinished = head_of(9000);
    assert_eq!(parse(&unfinished[..8191], listen), Ok(None));
    assert_eq!(
        parse(&unfinished[..8192], listen),
        Err(Status::HeadTooLarge)
    );
}

#[test]
fn a_large_body_does_not_count_towards_the_head() {
    let mut bytes = head_of(100);
    bytes.extend(vec![b'x'; 2 * MAX_HEAD]);
    assert_eq!(parse(&bytes, ip("127.0.0.1")), BOARD);
}

#[test]
fn a_newline_without_a_carriage_return_is_refused_at_once() {
    assert_eq!(read("\n"), Err(Status::BadRequest));
    assert_eq!(read("GET / HTTP/1.1\nHost: x"), Err(Status::BadRequest));
    assert_eq!(
        read("GET / HTTP/1.1\nHost:x\r\n\r\n"),
        Err(Status::BadRequest)
    );
    let long = "a".repeat(MAX_HEAD);
    for end in ["", "\r\n\r\n"] {
        assert_eq!(
            read(&format!("GET / HTTP/1.1\nX: {long}{end}")),
            Err(Status::BadRequest)
        );
    }
    assert_eq!(
        headers("Host: localhost\nX: y\r\n"),
        Err(Status::BadRequest)
    );
}

#[test]
fn a_carriage_return_without_a_line_feed_is_refused_at_once() {
    assert_eq!(read("GET / HTTP/1.1\rHost: x"), Err(Status::BadRequest));
    assert_eq!(read("\rX"), Err(Status::BadRequest));
    assert_eq!(
        read("GET / HTTP/1.1\r\r\nHost: localhost\r\n\r\n"),
        Err(Status::BadRequest)
    );
    assert_eq!(read("GET / HTTP/1.1\r\r\n\r\n"), Err(Status::BadRequest));
    let long = "a".repeat(MAX_HEAD);
    assert_eq!(
        read(&format!("GET / HTTP/1.1\rX: {long}")),
        Err(Status::BadRequest)
    );
}

#[test]
fn malformed_headers_are_a_bad_request() {
    for line in [
        "no colon",
        ": no name",
        "Host : localhost",
        " Folded: line",
        "X: a\rb",
        "X: a\u{0}b",
        "X: a\u{7f}b",
    ] {
        assert_eq!(
            headers(&format!("Host: localhost\r\n{line}\r\n")),
            Err(Status::BadRequest),
            "{line:?}"
        );
    }
}

#[test]
fn other_headers_may_hold_a_tab_or_bytes_that_are_not_utf_8() {
    let bytes = b"GET / HTTP/1.1\r\nX: a\tb\xff\r\nHost: localhost\r\n\r\n";
    assert_eq!(parse(bytes, ip("127.0.0.1")), BOARD);
}

#[test]
fn exactly_one_host_header_is_needed() {
    assert_eq!(headers(""), Err(Status::BadRequest));
    assert_eq!(
        headers("Host: localhost\r\nhost: localhost\r\n"),
        Err(Status::BadRequest)
    );
    assert_eq!(headers("hOsT:\t localhost \t\r\n"), BOARD);
}

#[test]
fn a_foreign_host_is_refused_before_its_method_and_path_are_looked_at() {
    for host in ["example.com", ""] {
        for line in ["GET /", "POST /", "GET /missing"] {
            assert_eq!(
                read(&format!("{line} HTTP/1.1\r\nHost: {host}\r\n\r\n")),
                Err(Status::Misdirected),
                "{line} for {host:?}"
            );
        }
    }
}

#[test]
fn loopback_names_are_ours_with_any_port() {
    let listen = ip("127.0.0.1");
    for host in [
        "localhost",
        "LocalHost:8080",
        "localhost:",
        "localhost:65535",
        "127.0.0.1",
        "127.0.0.1:1",
        "127.255.255.255:9",
        "[::1]",
        "[::1]:8080",
        "[0:0:0:0:0:0:0:1]:8080",
    ] {
        assert!(is_own_host(host, listen), "{host}");
    }
}

#[test]
fn the_listen_address_is_ours_and_its_neighbours_are_not() {
    let v4 = ip("10.1.2.3");
    assert!(is_own_host("10.1.2.3", v4));
    assert!(is_own_host("10.1.2.3:99", v4));
    assert!(is_own_host("localhost:99", v4));
    assert!(!is_own_host("10.1.2.2", v4));
    assert!(!is_own_host("10.1.2.4", v4));
    assert!(!is_own_host("10.1.2.3", ip("127.0.0.1")));

    let v6 = ip("fd00::7");
    assert!(is_own_host("[fd00::7]", v6));
    assert!(is_own_host("[FD00:0::7]:99", v6));
    assert!(!is_own_host("[fd00::8]:99", v6));
}

#[test]
fn every_other_host_is_foreign() {
    let listen = ip("127.0.0.1");
    for host in [
        "",
        ":80",
        "example.com",
        "localhost.example.com",
        "127.0.0.1.example.com",
        "localhost.",
        "a.localhost",
        "localhost localhost",
        "localhost:65536",
        "localhost:+80",
        "localhost:80a",
        "localhost:80:80",
        "user@localhost",
        "0.0.0.0",
        "126.255.255.255",
        "128.0.0.0",
        "127.1",
        "0177.0.0.1",
        "2130706433",
        "::1",
        "[::1",
        "[::1]80",
        "[::2]",
        "[::]",
        "[127.0.0.1]",
        "[localhost]",
        "[::ffff:127.0.0.1]",
        "[::1%lo]",
    ] {
        assert!(!is_own_host(host, listen), "{host:?}");
    }
}

#[test]
fn a_reply_head_is_exactly_this() {
    assert_eq!(
        response_head(Status::Ok, Content::Html, 1234),
        concat!(
            "HTTP/1.1 200 OK\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "Content-Length: 1234\r\n",
            "Connection: close\r\n",
            "Cache-Control: no-store\r\n",
            "Content-Security-Policy: default-src 'none'; style-src 'self'; ",
            "base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n",
            "X-Content-Type-Options: nosniff\r\n",
            "Referrer-Policy: no-referrer\r\n",
            "Cross-Origin-Resource-Policy: same-origin\r\n",
            "\r\n",
        )
    );
}

#[test]
fn a_reply_to_another_version_has_the_code_505() {
    let head = response_head(Status::VersionNotSupported, Content::Text, 0);
    let line = "HTTP/1.1 505 HTTP Version Not Supported\r\n";
    assert!(head.starts_with(line), "{head}");
}

#[test]
fn every_reply_carries_the_security_headers() {
    for status in [
        Status::Ok,
        Status::BadRequest,
        Status::NotFound,
        Status::MethodNotAllowed,
        Status::RequestTimeout,
        Status::Misdirected,
        Status::HeadTooLarge,
        Status::Unavailable,
        Status::VersionNotSupported,
    ] {
        for content in [Content::Html, Content::Css, Content::Text] {
            let head = response_head(status, content, 0);
            assert!(head.starts_with(&format!("HTTP/1.1 {}\r\n", status.line())));
            assert!(head.ends_with("\r\n\r\n"));
            for header in [
                "\r\nContent-Security-Policy: default-src 'none'; ",
                "\r\nX-Content-Type-Options: nosniff\r\n",
                "\r\nReferrer-Policy: no-referrer\r\n",
                "\r\nCache-Control: no-store\r\n",
                "\r\nCross-Origin-Resource-Policy: same-origin\r\n",
                "\r\nConnection: close\r\n",
            ] {
                assert!(head.contains(header), "{status:?} lacks {header:?}");
            }
            assert_eq!(
                head.contains("\r\nAllow: GET, HEAD\r\n"),
                status == Status::MethodNotAllowed
            );
        }
    }
}

#[test]
fn each_content_has_its_media_type() {
    for (content, media_type) in [
        (Content::Html, "text/html"),
        (Content::Css, "text/css"),
        (Content::Text, "text/plain"),
    ] {
        assert!(response_head(Status::Ok, content, 0).contains(&format!(
            "\r\nContent-Type: {media_type}; charset=utf-8\r\n"
        )));
    }
}

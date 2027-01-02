//! The listener over real sockets, with short limits unless a test says otherwise.

use std::future::ready;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use harbormaster_dashboard::http::{Content, MAX_HEAD, Route, Status, response_head};
use harbormaster_dashboard::listener::{Limits, Listener, Reply};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::task::yield_now;
use tokio::time::{advance, sleep, timeout};

const PAGE: &str = "<p>board</p>";
const GET: &[u8] = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
/// Longer than any test should wait, and far from every limit under test.
const LONG: Duration = Duration::from_secs(30);

const RELAXED: Limits = Limits {
    connections: 32,
    head: LONG,
    idle: LONG,
    reply: LONG,
};

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

async fn start_with(limits: Limits, page: &str) -> SocketAddr {
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), limits)
        .await
        .unwrap();
    let addr = listener.local_addr();
    let page = std::sync::Arc::<str>::from(page);
    tokio::spawn(listener.serve(move |route| {
        ready(match route {
            Route::Board => Reply {
                status: Status::Ok,
                content: Content::Html,
                body: page.clone(),
            },
            Route::Finished => Reply {
                status: Status::Unavailable,
                content: Content::Html,
                body: "away".into(),
            },
            Route::Style => Reply {
                status: Status::Ok,
                content: Content::Css,
                body: "p{}".into(),
            },
        })
    }));
    addr
}

async fn start(limits: Limits) -> SocketAddr {
    start_with(limits, PAGE).await
}

async fn connect(addr: SocketAddr) -> TcpStream {
    TcpStream::connect(addr).await.unwrap()
}

/// Everything until the other side ends the connection.
async fn rest(stream: &mut (impl AsyncReadExt + Unpin)) -> String {
    let mut reply = Vec::new();
    timeout(LONG, stream.read_to_end(&mut reply))
        .await
        .expect("the connection stayed open")
        .unwrap();
    String::from_utf8(reply).unwrap()
}

async fn ask(addr: SocketAddr, request: &[u8]) -> String {
    let mut stream = connect(addr).await;
    stream.write_all(request).await.unwrap();
    rest(&mut stream).await
}

fn whole(status: Status, content: Content, body: &str) -> String {
    response_head(status, content, body.len()) + body
}

fn page() -> String {
    whole(Status::Ok, Content::Html, PAGE)
}

fn refusal(status: Status, text: &str) -> String {
    whole(status, Content::Text, text)
}

mod address {
    use super::*;

    #[tokio::test]
    async fn an_address_that_is_not_loopback_is_refused_before_binding() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        for ip in [
            "0.0.0.0",
            "[::]",
            "10.0.0.1",
            "100.64.0.1",
            "192.168.1.1",
            "8.8.8.8",
            "128.0.0.1",
            "[::2]",
            "[fd00::1]",
            "[::ffff:127.0.0.1]",
        ] {
            let addr = format!("{ip}:{port}").parse().unwrap();
            let error = Listener::bind(addr, RELAXED).await.err().unwrap();
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{ip}: {error}");
        }
    }

    #[tokio::test]
    async fn both_loopback_families_are_served() {
        for (listen, host) in [("127.0.0.1:0", "127.0.0.1"), ("[::1]:0", "[::1]")] {
            let listener = Listener::bind(listen.parse().unwrap(), RELAXED)
                .await
                .unwrap();
            let addr = listener.local_addr();
            assert_ne!(addr.port(), 0);
            tokio::spawn(listener.serve(|_| {
                ready(Reply {
                    status: Status::Ok,
                    content: Content::Html,
                    body: PAGE.into(),
                })
            }));
            let request = format!("GET / HTTP/1.1\r\nHost: {host}:{}\r\n\r\n", addr.port());
            assert_eq!(ask(addr, request.as_bytes()).await, page(), "{listen}");
        }
    }

    /// The system remembers the connections of a program that has ended for a while. A
    /// dashboard that is started again must get its port all the same.
    #[cfg(unix)]
    #[tokio::test]
    async fn an_address_can_be_taken_again_right_after_a_reply() {
        let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), RELAXED)
            .await
            .unwrap();
        let addr = listener.local_addr();
        let serving = tokio::spawn(listener.serve(|_| {
            ready(Reply {
                status: Status::Ok,
                content: Content::Html,
                body: PAGE.into(),
            })
        }));
        assert_eq!(ask(addr, GET).await, page());
        serving.abort();
        assert!(serving.await.unwrap_err().is_cancelled());
        Listener::bind(addr, RELAXED).await.unwrap();
    }

    #[tokio::test]
    async fn a_taken_address_is_an_error() {
        let first = Listener::bind("127.0.0.1:0".parse().unwrap(), RELAXED)
            .await
            .unwrap();
        let error = Listener::bind(first.local_addr(), RELAXED)
            .await
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::AddrInUse);
    }
}

mod replies {
    use super::*;

    #[tokio::test]
    async fn each_route_gets_its_page_and_then_the_end_of_the_connection() {
        let addr = start(RELAXED).await;
        assert_eq!(ask(addr, GET).await, page());
        assert_eq!(
            ask(addr, b"GET /finished HTTP/1.1\r\nHost: localhost\r\n\r\n").await,
            whole(Status::Unavailable, Content::Html, "away")
        );
        assert_eq!(
            ask(addr, b"GET /style.css HTTP/1.1\r\nHost: localhost\r\n\r\n").await,
            whole(Status::Ok, Content::Css, "p{}")
        );
    }

    #[tokio::test]
    async fn only_the_first_request_on_a_connection_is_answered() {
        let addr = start(RELAXED).await;
        assert_eq!(ask(addr, &GET.repeat(3)).await, page());
    }

    #[tokio::test]
    async fn head_gets_the_same_head_and_no_body() {
        let addr = start(RELAXED).await;
        assert_eq!(
            ask(addr, b"HEAD / HTTP/1.1\r\nHost: localhost\r\n\r\n").await,
            response_head(Status::Ok, Content::Html, PAGE.len())
        );
        assert_eq!(
            ask(addr, b"HEAD /nothing HTTP/1.1\r\nHost: localhost\r\n\r\n").await,
            response_head(Status::NotFound, Content::Text, "404 Not Found\n".len())
        );
    }

    #[tokio::test]
    async fn a_refusal_names_its_status() {
        let addr = start(RELAXED).await;
        for (request, status, text) in [
            (
                "GET /nothing HTTP/1.1\r\nHost: localhost\r\n\r\n",
                Status::NotFound,
                "404 Not Found\n",
            ),
            (
                "GET / HTTP/1.1\r\nHost: board.example\r\n\r\n",
                Status::Misdirected,
                "421 Misdirected Request\n",
            ),
            (
                "GET / HTTP/1.1\r\n\r\n",
                Status::BadRequest,
                "400 Bad Request\n",
            ),
        ] {
            assert_eq!(
                ask(addr, request.as_bytes()).await,
                refusal(status, text),
                "{request}"
            );
        }
    }

    /// Closing with unread input would reset the connection and lose the reply.
    #[tokio::test]
    async fn a_refusal_arrives_although_a_long_body_follows() {
        let addr = start(RELAXED).await;
        let mut request = b"POST / HTTP/1.1\r\nHost: localhost\r\n\r\n".to_vec();
        request.resize(1 << 20, b'x');
        let (mut read, mut write) = connect(addr).await.into_split();
        let (reply, sent) = tokio::join!(rest(&mut read), write.write_all(&request));
        assert_eq!(
            reply,
            refusal(Status::MethodNotAllowed, "405 Method Not Allowed\n")
        );
        sent.unwrap();
    }

    #[tokio::test]
    async fn a_peer_that_still_sends_after_the_reply_is_not_reset_at_once() {
        let addr = start(RELAXED).await;
        let mut stream = connect(addr).await;
        let mut request = GET.to_vec();
        request.resize(64 << 10, b'x');
        stream.write_all(&request).await.unwrap();
        assert_eq!(rest(&mut stream).await, page());
        // A reset shows only in a write that comes after it.
        for _ in 0..3 {
            sleep(ms(100)).await;
            stream.write_all(b"x").await.unwrap();
        }
    }
}

mod head {
    use super::*;

    const LIMITED: Limits = Limits {
        head: ms(600),
        ..RELAXED
    };

    /// A valid request whose head is exactly `length` bytes long.
    fn head_of(length: usize) -> Vec<u8> {
        let start = "GET / HTTP/1.1\r\nHost: localhost\r\nX: ";
        let fill = "a".repeat(length - start.len() - 4);
        format!("{start}{fill}\r\n\r\n").into_bytes()
    }

    #[tokio::test]
    async fn a_head_of_8_kib_is_read_and_one_byte_more_is_refused() {
        let addr = start(RELAXED).await;
        let too_large = refusal(
            Status::HeadTooLarge,
            "431 Request Header Fields Too Large\n",
        );
        assert_eq!(ask(addr, &head_of(MAX_HEAD)).await, page());
        assert_eq!(ask(addr, &head_of(MAX_HEAD + 1)).await, too_large);
        let (mut read, mut write) = connect(addr).await.into_split();
        let endless = head_of(1 << 20);
        let (reply, _) = tokio::join!(rest(&mut read), write.write_all(&endless));
        assert_eq!(reply, too_large);
    }

    #[tokio::test]
    async fn a_head_in_pieces_is_answered() {
        let addr = start(RELAXED).await;
        let mut stream = connect(addr).await;
        stream.set_nodelay(true).unwrap();
        for piece in GET.chunks(GET.len().div_ceil(4)) {
            stream.write_all(piece).await.unwrap();
            sleep(ms(50)).await;
        }
        assert_eq!(rest(&mut stream).await, page());
    }

    /// The time runs from the start: a byte now and then does not extend it.
    #[tokio::test]
    async fn a_head_that_trickles_in_is_refused_at_the_limit() {
        let addr = start(LIMITED).await;
        let begun = Instant::now();
        let (mut read, mut write) = connect(addr).await.into_split();
        let trickle = async {
            write.write_all(&GET[..20]).await.unwrap();
            while write.write_all(b"a").await.is_ok() {
                sleep(ms(50)).await;
            }
        };
        let reply = tokio::select! {
            reply = timeout(ms(5_000), rest(&mut read)) => reply.expect("no end to the request"),
            () = trickle => panic!("the connection ended without a reply"),
        };
        assert_eq!(
            reply,
            refusal(Status::RequestTimeout, "408 Request Timeout\n")
        );
        assert!(begun.elapsed() >= LIMITED.head, "{:?}", begun.elapsed());
    }

    /// Browsers open connections in advance; a reply there would answer nothing.
    #[tokio::test]
    async fn a_connection_that_sends_nothing_is_closed_without_a_reply() {
        let addr = start(LIMITED).await;
        let begun = Instant::now();
        assert_eq!(ask(addr, b"").await, "");
        assert!(begun.elapsed() >= LIMITED.head, "{:?}", begun.elapsed());
    }

    #[tokio::test]
    async fn a_peer_that_ends_its_side_is_answered_at_once() {
        let addr = start(RELAXED).await;
        let begun = Instant::now();
        for (request, reply) in [
            (GET, page()),
            (
                &GET[..GET.len() - 2],
                refusal(Status::BadRequest, "400 Bad Request\n"),
            ),
            (b"", String::new()),
        ] {
            let mut stream = connect(addr).await;
            stream.write_all(request).await.unwrap();
            stream.shutdown().await.unwrap();
            assert_eq!(rest(&mut stream).await, reply);
        }
        assert!(begun.elapsed() < LONG / 2, "{:?}", begun.elapsed());
    }
}

mod connections {
    use super::*;

    #[tokio::test]
    async fn at_the_limit_a_new_connection_waits_for_a_free_place() {
        let addr = start(Limits {
            connections: 3,
            ..RELAXED
        })
        .await;
        let first = connect(addr).await;
        let _second = connect(addr).await;
        assert_eq!(ask(addr, GET).await, page());

        let _third = connect(addr).await;
        let mut waiting = Box::pin(ask(addr, GET));
        assert!(timeout(ms(500), &mut waiting).await.is_err());
        drop(first);
        assert_eq!(waiting.await, page());
    }

    #[tokio::test]
    async fn a_peer_that_never_closes_gives_its_place_back() {
        let addr = start(Limits {
            connections: 1,
            ..RELAXED
        })
        .await;
        let mut kept = connect(addr).await;
        kept.write_all(GET).await.unwrap();
        assert_eq!(rest(&mut kept).await, page());
        let next = timeout(LONG / 2, ask(addr, GET)).await;
        assert_eq!(next.unwrap(), page());
        drop(kept);
    }

    /// Keeps the stopped clock from jumping ahead while the network is waited for, until
    /// what is returned is dropped. A test that hangs lets it go in the end.
    fn hold_the_clock() -> std::sync::mpsc::Sender<()> {
        let (hold, held) = std::sync::mpsc::channel();
        tokio::task::spawn_blocking(move || held.recv_timeout(LONG));
        hold
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_that_closes_gives_its_place_back_at_once() {
        let _hold = hold_the_clock();
        let addr = start(Limits {
            connections: 1,
            ..RELAXED
        })
        .await;
        let begun = tokio::time::Instant::now();
        assert_eq!(ask(addr, GET).await, page());
        assert_eq!(ask(addr, GET).await, page());
        assert_eq!(begun.elapsed(), ms(0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_that_never_closes_keeps_its_place_for_1_second_after_the_reply() {
        let _hold = hold_the_clock();
        let addr = start(Limits {
            connections: 1,
            ..RELAXED
        })
        .await;
        let mut kept = connect(addr).await;
        kept.write_all(GET).await.unwrap();
        assert_eq!(rest(&mut kept).await, page());

        let replied = tokio::time::Instant::now();
        let next = tokio::spawn(ask(addr, GET));
        advance(ms(999)).await;
        for _ in 0..100 {
            yield_now().await;
        }
        assert!(!next.is_finished(), "too early");
        advance(ms(1)).await;
        assert_eq!(next.await.unwrap(), page());
        assert_eq!(replied.elapsed(), ms(1_000));
    }

    #[tokio::test]
    async fn the_stated_limits_are_the_default() {
        let limits = Limits::default();
        assert_eq!(limits.connections, 32);
        assert_eq!(limits.head, Duration::from_secs(5));
        assert_eq!(limits.idle, Duration::from_secs(10));
        assert_eq!(limits.reply, Duration::from_secs(5 * 60));
    }
}

mod slow_readers {
    use super::*;

    const LENGTH: usize = 8 << 20;

    /// A reader that keeps little in the system's own buffer.
    async fn connect_small(addr: SocketAddr) -> TcpStream {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(64 << 10).unwrap();
        socket.connect(addr).await.unwrap()
    }

    /// Reads about 0.8 MB a second, to the end of the connection. The number of bytes.
    async fn read_steadily(stream: &mut TcpStream) -> std::io::Result<usize> {
        let mut buffer = [0; 8 << 10];
        let mut length = 0;
        loop {
            match stream.read(&mut buffer).await? {
                0 => return Ok(length),
                n => length += n,
            }
            sleep(ms(10)).await;
        }
    }

    /// A reply that is cut short ends in an error, not as if it were whole.
    fn assert_reset(end: std::io::Result<usize>) {
        assert_eq!(end.unwrap_err().kind(), ErrorKind::ConnectionReset);
    }

    fn head_length() -> usize {
        response_head(Status::Ok, Content::Html, LENGTH).len()
    }

    /// The rate is so low that the system's usual send buffer, a few MiB, would take
    /// longer than the idle limit to show that anything was read.
    #[tokio::test]
    async fn a_slow_but_steady_reader_gets_the_whole_reply() {
        let limits = Limits {
            idle: ms(1_000),
            // Reading takes 10 seconds, and longer where the system's timer is coarse.
            reply: LONG * 4,
            ..RELAXED
        };
        let addr = start_with(limits, &"a".repeat(LENGTH)).await;
        let mut stream = connect_small(addr).await;
        stream.write_all(GET).await.unwrap();
        let begun = Instant::now();
        let length = read_steadily(&mut stream).await.unwrap();
        assert_eq!(length, head_length() + LENGTH);
        assert!(begun.elapsed() > limits.idle * 4, "{:?}", begun.elapsed());
    }

    #[tokio::test]
    async fn a_reader_that_stops_is_dropped() {
        let limits = Limits {
            connections: 1,
            idle: ms(600),
            ..RELAXED
        };
        let addr = start_with(limits, &"a".repeat(LENGTH)).await;
        let mut stopped = connect_small(addr).await;
        stopped.write_all(GET).await.unwrap();
        let begun = Instant::now();
        let next = ask(addr, b"GET /style.css HTTP/1.1\r\nHost: localhost\r\n\r\n");
        let next = timeout(LONG / 2, next)
            .await
            .expect("the place stayed taken");
        assert_eq!(next, whole(Status::Ok, Content::Css, "p{}"));
        assert!(begun.elapsed() >= limits.idle, "{:?}", begun.elapsed());
        assert_reset(stopped.read_to_end(&mut Vec::new()).await);
    }

    #[tokio::test]
    async fn a_reply_ends_at_its_limit_however_steady_the_reader() {
        let limits = Limits {
            reply: ms(1_500),
            ..RELAXED
        };
        let addr = start_with(limits, &"a".repeat(LENGTH)).await;
        let mut stream = connect_small(addr).await;
        stream.write_all(GET).await.unwrap();
        let begun = Instant::now();
        assert_reset(read_steadily(&mut stream).await);
        assert!(begun.elapsed() >= limits.reply, "{:?}", begun.elapsed());
    }
}

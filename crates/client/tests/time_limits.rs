//! The client's time limits, against a hand-written server.
//! The clock stands still unless a test moves it, so each limit is checked to the
//! millisecond and no test waits for it.

use std::net::SocketAddr;
use std::time::Duration;

use harbormaster_client::{Client, Error, Note};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::{JoinHandle, yield_now};
use tokio::time::{advance, sleep, timeout};

const MS: Duration = Duration::from_millis(1);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const LIMIT: Duration = Duration::from_secs(30);
const COUNT: &str = "{\"op\":\"count_notes\"}\n";

/// Keeps a stopped clock from jumping ahead while only the network is waited for. After a
/// minute of real time it lets go, so that a test that hangs meets its time limits.
struct StoppedClock {
    _hold: std::sync::mpsc::Sender<()>,
}

impl StoppedClock {
    fn new() -> Self {
        let (_hold, held) = std::sync::mpsc::channel();
        tokio::task::spawn_blocking(move || held.recv_timeout(Duration::from_secs(60)));
        Self { _hold }
    }
}

/// Lets every task run until only time or the network can take it further.
async fn settle() {
    for _ in 0..100 {
        yield_now().await;
    }
}

/// The pieces of one reply, each with the wait before it.
type Reply = Vec<(Duration, &'static str)>;

/// Answers one request on one connection for each reply it is given, and then only reads.
struct Fake {
    addr: SocketAddr,
    requests: UnboundedReceiver<String>,
    /// Gives what came after the last request that has a reply.
    server: JoinHandle<String>,
    _clock: StoppedClock,
}

impl Fake {
    async fn start(replies: Vec<Reply>) -> Self {
        let clock = StoppedClock::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (seen, requests) = unbounded_channel();
        let server = tokio::spawn(async move {
            let mut stream = BufReader::new(listener.accept().await.unwrap().0);
            for reply in replies {
                let mut request = String::new();
                stream.read_line(&mut request).await.unwrap();
                seen.send(request).unwrap();
                for (wait, bytes) in reply {
                    sleep(wait).await;
                    stream.write_all(bytes.as_bytes()).await.unwrap();
                }
            }
            let mut rest = String::new();
            stream.read_to_string(&mut rest).await.unwrap();
            rest
        });
        Self {
            addr,
            requests,
            server,
            _clock: clock,
        }
    }

    /// The next request, once the server waits before its reply.
    async fn request(&mut self) -> String {
        let request = timeout(365 * DAY, self.requests.recv())
            .await
            .expect("the request did not come")
            .unwrap();
        settle().await;
        request
    }

    /// Checks that the client sent nothing more.
    async fn finish(self, client: Client) {
        drop(client);
        assert_eq!(self.server.await.unwrap(), "");
    }
}

fn count(mut client: Client) -> JoinHandle<(Client, Result<u64, Error>)> {
    tokio::spawn(async move {
        let got = client.count_notes().await;
        (client, got)
    })
}

/// Moves the clock on by `time`, when `call` must end, and not 1 ms sooner or later.
async fn ends_after<T>(time: Duration, call: JoinHandle<T>) -> T {
    advance(time - MS).await;
    settle().await;
    assert!(!call.is_finished(), "too early");
    advance(MS).await;
    settle().await;
    assert!(call.is_finished(), "too late");
    call.await.unwrap()
}

#[track_caller]
fn assert_a_change_may_have_happened(got: &Result<impl std::fmt::Debug, Error>, after: Duration) {
    match got {
        Err(
            e @ Error::TimedOut {
                limit,
                may_have_changed: true,
            },
        ) => {
            assert_eq!(*limit, after);
            assert_eq!(
                e.to_string(),
                format!(
                    "no answer within {after:?}; the request may have reached the server, so a \
                     change may have happened: connect again and look before repeating it"
                )
            );
        }
        _ => panic!("{got:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn a_write_without_an_answer_ends_at_the_limit_and_is_sent_once() {
    let mut fake = Fake::start(vec![vec![]]).await;
    let mut c = Client::connect(fake.addr).await.unwrap();
    c.set_call_limit(Some(LIMIT));
    let call = tokio::spawn(async move {
        let got = c.finish_task("t1", "a", 1, "done").await;
        (c, got)
    });
    assert!(fake.request().await.contains("finish_task"));
    let (mut c, got) = ends_after(LIMIT, call).await;
    assert_a_change_may_have_happened(&got, LIMIT);

    assert!(!c.is_usable());
    let next = c.count_notes().await;
    assert!(matches!(next, Err(Error::Interrupted)), "{next:?}");
    fake.finish(c).await;
}

#[tokio::test(start_paused = true)]
async fn an_answer_just_before_the_limit_counts() {
    let mut fake = Fake::start(vec![vec![(LIMIT - MS, "{\"count\":1}\n")]]).await;
    let mut c = Client::connect(fake.addr).await.unwrap();
    c.set_call_limit(Some(LIMIT));
    let call = count(c);
    assert_eq!(fake.request().await, COUNT);
    advance(LIMIT - MS).await;
    let (c, got) = call.await.unwrap();
    assert_eq!(got.unwrap(), 1);
    assert!(c.is_usable());
    fake.finish(c).await;
}

#[tokio::test(start_paused = true)]
async fn the_limit_is_on_the_whole_call_also_while_pieces_of_the_reply_come() {
    let reply = vec![(MS, "{\"cou"), (LIMIT - 2 * MS, "nt\":")];
    let mut fake = Fake::start(vec![reply]).await;
    let mut c = Client::connect(fake.addr).await.unwrap();
    c.set_call_limit(Some(LIMIT));
    let call = count(c);
    assert_eq!(fake.request().await, COUNT);
    advance(MS).await;
    settle().await;
    let (c, got) = ends_after(LIMIT - MS, call).await;
    assert_a_change_may_have_happened(&got, LIMIT);
    assert!(!c.is_usable());
    fake.finish(c).await;
}

/// The request is more than the connection holds, and the server reads none of it.
#[tokio::test(start_paused = true)]
async fn a_request_that_cannot_be_sent_ends_at_the_limit() {
    let _clock = StoppedClock::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut c = Client::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let _unread = listener.accept().await.unwrap();
    c.set_call_limit(Some(LIMIT));
    let call = tokio::spawn(async move {
        let note = Note::new("n1", 1, "a", "k", "x".repeat(64 << 20));
        c.insert_note(&note).await
    });
    settle().await;
    let got = ends_after(LIMIT, call).await;
    assert_a_change_may_have_happened(&got, LIMIT);
}

#[tokio::test(start_paused = true)]
async fn each_call_has_the_whole_limit_and_the_time_between_calls_is_free() {
    let slow = |reply| vec![(LIMIT - MS, reply)];
    let mut fake = Fake::start(vec![slow("{\"count\":1}\n"), slow("{\"count\":2}\n")]).await;
    let mut c = Client::connect(fake.addr).await.unwrap();
    c.set_call_limit(Some(LIMIT));
    for n in 1..=2 {
        advance(DAY).await;
        let call = count(c);
        assert_eq!(fake.request().await, COUNT);
        advance(LIMIT - MS).await;
        let got;
        (c, got) = call.await.unwrap();
        assert_eq!(got.unwrap(), n);
    }
    fake.finish(c).await;
}

/// A call after one that used almost all of its limit still gets the whole limit.
#[tokio::test(start_paused = true)]
async fn a_call_after_the_first_ends_at_its_own_limit_and_is_sent_once() {
    let first = vec![(LIMIT - MS, "{\"count\":1}\n")];
    let mut fake = Fake::start(vec![first, vec![]]).await;
    let mut c = Client::connect(fake.addr).await.unwrap();
    c.set_call_limit(Some(LIMIT));

    let call = count(c);
    assert_eq!(fake.request().await, COUNT);
    advance(LIMIT - MS).await;
    let (mut c, got) = call.await.unwrap();
    assert_eq!(got.unwrap(), 1);
    assert!(c.is_usable());

    advance(DAY).await;
    let call = tokio::spawn(async move {
        let got = c.finish_task("t1", "a", 1, "done").await;
        (c, got)
    });
    assert!(fake.request().await.contains("finish_task"));
    let (c, got) = ends_after(LIMIT, call).await;
    assert_a_change_may_have_happened(&got, LIMIT);
    assert!(!c.is_usable());
    fake.finish(c).await;
}

#[tokio::test(start_paused = true)]
async fn a_call_waits_as_long_as_it_takes_unless_a_limit_is_set() {
    for (connect_limit, set) in [
        (None, vec![]),
        (Some(LIMIT), vec![]),
        (None, vec![Some(MS), None]),
        (None, vec![Some(Duration::MAX)]),
    ] {
        let mut fake = Fake::start(vec![vec![(DAY, "{\"count\":1}\n")]]).await;
        let mut c = Client::connect_with_limit(fake.addr, connect_limit)
            .await
            .unwrap();
        for limit in set {
            c.set_call_limit(limit);
        }
        let call = count(c);
        assert_eq!(fake.request().await, COUNT);
        advance(DAY).await;
        let (c, got) = call.await.unwrap();
        assert_eq!(got.unwrap(), 1);
        fake.finish(c).await;
    }
}

/// Linux leaves an attempt to connect without an answer while the queue is full.
#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn connecting_ends_at_its_limit_and_says_that_nothing_was_sent() {
    let _clock = StoppedClock::new();
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let full = socket.listen(0).unwrap();
    let addr = full.local_addr().unwrap();
    let mut queue = Vec::new();
    while let Ok(stream) = std::net::TcpStream::connect_timeout(&addr, 200 * MS) {
        queue.push(stream);
    }

    // A limit of zero is a limit here too.
    let zero = tokio::spawn(Client::connect_with_limit(addr, Some(Duration::ZERO)));
    settle().await;
    assert!(zero.is_finished(), "it waits");
    assert!(matches!(
        zero.await.unwrap(),
        Err(Error::TimedOut {
            limit: Duration::ZERO,
            may_have_changed: false
        })
    ));

    let unlimited = tokio::spawn(Client::connect(addr));
    let limited = tokio::spawn(Client::connect_with_limit(addr, Some(LIMIT)));
    settle().await;
    let Err(e) = ends_after(LIMIT, limited).await else {
        panic!("connected to a full queue");
    };
    assert!(
        matches!(
            e,
            Error::TimedOut {
                limit: LIMIT,
                may_have_changed: false
            }
        ),
        "{e:?}"
    );
    assert_eq!(
        e.to_string(),
        "no connection within 30s; nothing was sent, so nothing changed"
    );
    assert!(!unlimited.is_finished());
    unlimited.abort();
}

/// A program may run tokio without timers, and only a limit needs them.
#[test]
fn a_client_without_limits_needs_no_timers() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut c = Client::connect(addr).await.unwrap();
        let mut stream = listener.accept().await.unwrap().0;
        stream.write_all(b"{\"count\":1}\n").await.unwrap();
        assert_eq!(c.count_notes().await.unwrap(), 1);
    });
}

/// The limit of a call is the one that is set when it starts, whatever held before.
#[tokio::test(start_paused = true)]
async fn a_limit_that_is_changed_between_calls_holds_from_the_next_call_on() {
    for (before, after) in [
        (Some(LIMIT), Some(2 * LIMIT)),
        (Some(LIMIT), Some(LIMIT / 2 + MS)),
        (None, Some(LIMIT)),
        (Some(LIMIT), None),
    ] {
        let second = after.map_or_else(|| vec![(DAY, "{\"count\":2}\n")], |_| vec![]);
        let mut fake = Fake::start(vec![vec![(MS, "{\"count\":1}\n")], second]).await;
        let mut c = Client::connect(fake.addr).await.unwrap();
        c.set_call_limit(before);
        let call = count(c);
        assert_eq!(fake.request().await, COUNT);
        advance(MS).await;
        let (mut c, got) = call.await.unwrap();
        assert_eq!(got.unwrap(), 1);

        c.set_call_limit(after);
        let call = count(c);
        assert_eq!(fake.request().await, COUNT);
        let c = match after {
            Some(after) => {
                let (c, got) = ends_after(after, call).await;
                assert_a_change_may_have_happened(&got, after);
                c
            }
            None => {
                // The reply crosses the network, so wait for it rather than count yields.
                advance(DAY).await;
                let (c, got) = call.await.unwrap();
                assert_eq!(got.unwrap(), 2);
                c
            }
        };
        fake.finish(c).await;
    }
}

/// Zero is a limit, and not a way to say that there is none.
#[tokio::test(start_paused = true)]
async fn a_call_with_a_limit_of_zero_does_not_wait() {
    let fake = Fake::start(vec![]).await;
    let mut c = Client::connect(fake.addr).await.unwrap();
    c.set_call_limit(Some(Duration::ZERO));
    let call = count(c);
    settle().await;
    assert!(call.is_finished(), "it waits");
    let (c, got) = call.await.unwrap();
    assert_a_change_may_have_happened(&got, Duration::ZERO);
    assert!(!c.is_usable());
}

#[tokio::test(start_paused = true)]
async fn the_longest_limit_does_not_keep_a_client_from_connecting() {
    let fake = Fake::start(vec![]).await;
    let c = Client::connect_with_limit(fake.addr, Some(Duration::MAX))
        .await
        .unwrap();
    fake.finish(c).await;
}

/// The limits of time and of length do not get in each other's way, whichever is set first.
#[tokio::test(start_paused = true)]
async fn the_limit_that_is_reached_first_gives_its_error() {
    for time_first in [true, false] {
        for (reply, too_long) in [("{\"count\":12345}\n", true), ("{\"cou", false)] {
            let mut fake = Fake::start(vec![vec![(MS, reply)]]).await;
            let mut c = Client::connect(fake.addr).await.unwrap();
            if time_first {
                c.set_call_limit(Some(LIMIT));
            }
            c.set_reply_limit(Some(10));
            if !time_first {
                c.set_call_limit(Some(LIMIT));
            }
            let call = count(c);
            assert_eq!(fake.request().await, COUNT);
            advance(MS).await;
            if too_long {
                let (c, got) = call.await.unwrap();
                assert!(
                    matches!(got, Err(Error::ReplyTooLarge { limit: 10 })),
                    "{got:?}"
                );
                assert!(!c.is_usable());
                fake.finish(c).await;
            } else {
                settle().await;
                let (c, got) = ends_after(LIMIT - MS, call).await;
                assert_a_change_may_have_happened(&got, LIMIT);
                fake.finish(c).await;
            }
        }
    }
}

/// Half a request is on its way, so another one behind it would be read as its rest.
#[tokio::test(start_paused = true)]
async fn a_call_that_is_dropped_while_it_sends_leaves_the_client_unusable() {
    let _clock = StoppedClock::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut c = Client::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let mut unread = listener.accept().await.unwrap().0;
    c.set_call_limit(Some(LIMIT));
    let note = Note::new("n1", 1, "a", "k", "x".repeat(64 << 20));
    tokio::select! {
        biased;
        got = c.insert_note(&note) => panic!("all of it was sent: {got:?}"),
        () = settle() => {}
    }

    assert!(!c.is_usable());
    let next = c.count_notes().await;
    assert!(matches!(next, Err(Error::Interrupted)), "{next:?}");
    drop(c);
    let mut sent = String::new();
    unread.read_to_string(&mut sent).await.unwrap();
    assert!(!sent.is_empty());
    assert!(!sent.contains('\n') && !sent.contains("count_notes"));
}

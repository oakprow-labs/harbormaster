//! The shared copy, against a hand-written server that records every request for the tasks.
//! The clock stands still unless a test moves it, so each time limit is checked to the
//! millisecond.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use harbormaster_dashboard::board::{Board, MAX_READ, Snapshot, TaskNote, Trouble, View};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::{JoinHandle, yield_now};
use tokio::time::{advance, sleep, timeout};

const MS: Duration = Duration::from_millis(1);

const fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// Keeps a stopped clock from jumping ahead while only the network is waited for. After a
/// minute of real time it lets go, so that a test that hangs meets its time limits.
struct StoppedClock {
    _hold: std::sync::mpsc::Sender<()>,
}

impl StoppedClock {
    fn new() -> Self {
        let (_hold, held) = std::sync::mpsc::channel();
        tokio::task::spawn_blocking(move || held.recv_timeout(secs(60)));
        Self { _hold }
    }
}

/// Lets every task run until only time or the network can take it further.
async fn settle() {
    for _ in 0..100 {
        yield_now().await;
    }
}

/// What the server does with a request.
enum Act {
    /// Sends the bytes and keeps the connection.
    Send(Vec<u8>),
    /// Waits first, then sends the bytes and keeps the connection.
    SendAfter(Duration, Vec<u8>),
    /// Sends the bytes and closes.
    Close(Vec<u8>),
    /// Waits, then closes without a word.
    CloseAfter(Duration),
    /// Drops the connection as a program that crashed would.
    Reset,
    /// Sends a line that never ends.
    Endless,
}

fn line(reply: &str) -> Vec<u8> {
    format!("{reply}\n").into_bytes()
}

/// A whole reply with one open task.
fn list(id: &str) -> Vec<u8> {
    line(&format!(
        r#"{{"tasks":[{{"id":"{id}","title":"T","state":"open","owner":null,"version":0,"lease_until":null}}]}}"#
    ))
}

/// The reply to a request for the notes: the task, the text and the time of each.
fn notes(of: &[(Option<&str>, &str, Option<i64>)]) -> Vec<u8> {
    let number = |n: Option<i64>| n.map_or("null".to_owned(), |n| n.to_string());
    let notes: Vec<String> = of
        .iter()
        .map(|(task, text, received_at)| {
            let task = task.map_or("null".to_owned(), |task| format!("\"{task}\""));
            let received_at = number(*received_at);
            format!(
                r#"{{"id":"n","ts":5,"author":"ann","kind":"note","task":{task},"received_at":{received_at},"body_start":"{text}","body_bytes":9}}"#
            )
        })
        .collect();
    line(&format!(r#"{{"notes":[{}]}}"#, notes.join(",")))
}

/// The first bytes of [`list`].
fn part() -> Vec<u8> {
    list("part")[..30].to_vec()
}

/// Serves one connection after the other, one act for each request for the tasks. A request
/// for the notes gets the same reply each time.
struct Fake {
    addr: SocketAddr,
    /// The number of the connection that each request for the tasks came on.
    seen: watch::Receiver<Vec<usize>>,
    server: JoinHandle<()>,
    _clock: StoppedClock,
}

impl Fake {
    async fn start(acts: impl IntoIterator<Item = Act>) -> Self {
        Self::start_at("127.0.0.1:0".parse().unwrap(), acts).await
    }

    async fn start_at(addr: SocketAddr, acts: impl IntoIterator<Item = Act>) -> Self {
        Self::start_with_notes(addr, acts, notes(&[])).await
    }

    async fn start_with_notes(
        addr: SocketAddr,
        acts: impl IntoIterator<Item = Act>,
        notes: Vec<u8>,
    ) -> Self {
        Self::start_with_replies(addr, acts, notes.clone(), notes).await
    }

    async fn start_with_replies(
        addr: SocketAddr,
        acts: impl IntoIterator<Item = Act>,
        last: Vec<u8>,
        recent: Vec<u8>,
    ) -> Self {
        let clock = StoppedClock::new();
        let listener = TcpListener::bind(addr).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (record, seen) = watch::channel(Vec::new());
        Self {
            addr,
            seen,
            server: tokio::spawn(serve(
                listener,
                acts.into_iter().collect(),
                last,
                recent,
                record,
            )),
            _clock: clock,
        }
    }

    fn board(&self) -> Arc<Board> {
        Arc::new(Board::new(self.addr))
    }

    async fn arrived(&mut self, requests: usize) {
        let enough = |seen: &Vec<usize>| seen.len() >= requests;
        timeout(secs(3600), self.seen.wait_for(enough))
            .await
            .expect("the request did not come")
            .unwrap();
    }

    fn requests(&self) -> Vec<usize> {
        assert!(!self.server.is_finished(), "the server met a surprise");
        self.seen.borrow().clone()
    }

    /// Ends the server and its connection, and frees its port.
    async fn stop(self) -> SocketAddr {
        self.server.abort();
        assert!(self.server.await.unwrap_err().is_cancelled());
        self.addr
    }
}

async fn serve(
    listener: TcpListener,
    acts: Vec<Act>,
    last: Vec<u8>,
    recent: Vec<u8>,
    record: watch::Sender<Vec<usize>>,
) {
    let mut acts = acts.into_iter();
    for connection in 1.. {
        let mut stream = BufReader::new(listener.accept().await.unwrap().0);
        loop {
            let mut request = String::new();
            if !matches!(stream.read_line(&mut request).await, Ok(1..)) {
                break;
            }
            if request == "{\"op\":\"list_last_notes\"}\n" {
                let _ = stream.write_all(&last).await;
                continue;
            }
            if request == "{\"limit\":200,\"op\":\"list_recent_notes\"}\n" {
                let _ = stream.write_all(&recent).await;
                continue;
            }
            assert_eq!(request, "{\"op\":\"list_tasks\"}\n");
            let act = acts.next().expect("one request too many");
            record.send_modify(|seen| seen.push(connection));
            // The reader may be gone before it has everything.
            match act {
                Act::Send(bytes) => {
                    let _ = stream.write_all(&bytes).await;
                }
                Act::SendAfter(wait, bytes) => {
                    sleep(wait).await;
                    let _ = stream.write_all(&bytes).await;
                }
                Act::Close(bytes) => {
                    let _ = stream.write_all(&bytes).await;
                    break;
                }
                Act::CloseAfter(wait) => {
                    sleep(wait).await;
                    break;
                }
                Act::Reset => {
                    stream.get_ref().set_zero_linger().unwrap();
                    break;
                }
                Act::Endless => while stream.write_all(&[b'a'; 64 << 10]).await.is_ok() {},
            }
        }
    }
}

fn look(board: &Arc<Board>) -> JoinHandle<Arc<View>> {
    let board = Arc::clone(board);
    tokio::spawn(async move { board.look().await })
}

#[track_caller]
fn current(view: Arc<View>) -> Arc<Snapshot> {
    match &*view {
        View::Current(snapshot) => Arc::clone(snapshot),
        View::Failed { trouble, .. } => panic!("{trouble:?}"),
    }
}

#[track_caller]
fn failed(view: Arc<View>) -> (Trouble, Option<Arc<Snapshot>>) {
    match &*view {
        View::Current(snapshot) => panic!("{snapshot:?}"),
        View::Failed { trouble, last } => (*trouble, last.clone()),
    }
}

/// Moves the clock on by `time`, when `looking` must fail, and not 1 ms sooner or later.
async fn fails_after(
    time: Duration,
    looking: JoinHandle<Arc<View>>,
) -> (Trouble, Option<Arc<Snapshot>>) {
    advance(time - MS).await;
    settle().await;
    assert!(!looking.is_finished(), "too early");
    advance(MS).await;
    settle().await;
    assert!(looking.is_finished(), "too late");
    failed(looking.await.unwrap())
}

fn ids(snapshot: &Snapshot) -> Vec<&str> {
    snapshot.tasks.iter().map(|task| task.id.as_str()).collect()
}

fn unix_now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_secs().try_into().unwrap()
}

mod sharing {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn all_tasks_are_read_with_the_time_before_the_read() {
        let reply = line(
            r#"{"tasks":[{"id":"a","title":"<b>","state":"claimed","owner":"x","version":3,"lease_until":1766275200},{"id":"b","title":"","state":"cancelled","owner":null,"version":0,"lease_until":null,"added_later":1}]}"#,
        );
        let mut fake = Fake::start([Act::SendAfter(secs(3), reply)]).await;
        let board = fake.board();
        let before = unix_now();
        let looking = look(&board);
        fake.arrived(1).await;
        let after = unix_now();
        advance(secs(3)).await;
        let snapshot = current(looking.await.unwrap());

        assert!((before..=after).contains(&snapshot.now));
        assert_eq!(snapshot.began.elapsed(), secs(3));
        let [a, b] = &snapshot.tasks[..] else {
            panic!("{snapshot:?}")
        };
        assert_eq!((a.id.as_str(), a.title.as_str()), ("a", "<b>"));
        assert_eq!((a.state.as_str(), a.version), ("claimed", 3));
        assert_eq!(a.owner.as_deref(), Some("x"));
        assert_eq!(a.lease_until, Some(1_766_275_200));
        assert_eq!((b.id.as_str(), b.title.as_str()), ("b", ""));
        assert_eq!((b.state.as_str(), b.version), ("cancelled", 0));
        assert_eq!((b.owner.as_deref(), b.lease_until), (None, None));
    }

    #[tokio::test(start_paused = true)]
    async fn a_copy_is_read_again_at_5_seconds_and_only_when_asked() {
        let fake = Fake::start(["t1", "t2", "t3"].map(|id| Act::Send(list(id)))).await;
        let board = fake.board();
        let first = current(board.look().await);
        assert_eq!(ids(&first), ["t1"]);

        advance(secs(5) - MS).await;
        assert!(Arc::ptr_eq(&current(board.look().await), &first));
        assert_eq!(fake.requests(), [1]);

        advance(MS).await;
        assert_eq!(ids(&current(board.look().await)), ["t2"]);
        assert_eq!(fake.requests(), [1, 1]);

        advance(secs(3600)).await;
        settle().await;
        assert_eq!(fake.requests(), [1, 1]);
        assert_eq!(ids(&current(board.look().await)), ["t3"]);
        assert_eq!(fake.requests(), [1, 1, 1]);
    }

    /// The read takes longer than a copy stays fresh, and still serves all who waited.
    #[tokio::test(start_paused = true)]
    async fn viewers_who_come_during_a_read_share_it() {
        let mut fake = Fake::start([Act::SendAfter(secs(6), list("t1"))]).await;
        let board = fake.board();
        let mut viewers = vec![look(&board)];
        fake.arrived(1).await;
        viewers.extend((0..39).map(|_| look(&board)));
        settle().await;
        advance(secs(6)).await;

        let first = current(viewers.remove(0).await.unwrap());
        assert_eq!(ids(&first), ["t1"]);
        for viewer in viewers {
            assert!(Arc::ptr_eq(&current(viewer.await.unwrap()), &first));
        }
        assert_eq!(fake.requests(), [1]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_is_shared_for_5_seconds_too() {
        let mut fake =
            Fake::start([Act::SendAfter(secs(6), line("{}")), Act::Send(list("t1"))]).await;
        let board = fake.board();
        let viewers = [look(&board), look(&board)];
        fake.arrived(1).await;
        advance(secs(6)).await;
        for viewer in viewers {
            assert_eq!(failed(viewer.await.unwrap()), (Trouble::Wrong, None));
        }

        advance(secs(5) - MS).await;
        assert_eq!(failed(board.look().await), (Trouble::Wrong, None));
        assert_eq!(fake.requests(), [1]);

        advance(MS).await;
        assert_eq!(ids(&current(board.look().await)), ["t1"]);
        assert_eq!(fake.requests(), [1, 2]);
    }

    /// The next viewer in line starts anew, on a connection that no old reply can come on.
    #[tokio::test(start_paused = true)]
    async fn a_viewer_who_leaves_during_the_read_does_not_spoil_it_for_others() {
        let mut fake = Fake::start([
            Act::Send(list("t1")),
            Act::SendAfter(secs(1), list("t2")),
            Act::Send(list("t3")),
        ])
        .await;
        let board = fake.board();
        let first = current(board.look().await);
        advance(secs(5)).await;
        let leaving = look(&board);
        fake.arrived(2).await;
        let waiting = look(&board);
        settle().await;
        leaving.abort();
        assert!(leaving.await.unwrap_err().is_cancelled());
        advance(secs(1)).await;

        let next = current(waiting.await.unwrap());
        assert_eq!((ids(&first), ids(&next)), (vec!["t1"], vec!["t3"]));
        assert_eq!(fake.requests(), [1, 1, 2]);
    }
}

mod time {
    use super::*;

    /// Neither silence nor half a reply extends the time.
    #[tokio::test(start_paused = true)]
    async fn a_read_ends_at_10_seconds() {
        for act in [
            Act::Send(Vec::new()),
            Act::Send(part()),
            Act::SendAfter(secs(9), part()),
        ] {
            let mut fake = Fake::start([act]).await;
            let looking = look(&fake.board());
            fake.arrived(1).await;
            advance(secs(9)).await;
            settle().await;
            let shown = fails_after(secs(1), looking).await;
            assert_eq!(shown, (Trouble::Slow, None));
            assert_eq!(fake.requests(), [1]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_just_before_10_seconds_counts() {
        let mut fake = Fake::start([Act::SendAfter(secs(10) - MS, list("t1"))]).await;
        let looking = look(&fake.board());
        fake.arrived(1).await;
        advance(secs(10) - MS).await;
        assert_eq!(ids(&current(looking.await.unwrap())), ["t1"]);
    }

    /// Linux leaves an attempt to connect without an answer while the queue is full.
    #[cfg(target_os = "linux")]
    #[tokio::test(start_paused = true)]
    async fn connecting_ends_at_5_seconds() {
        let _clock = StoppedClock::new();
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let full = socket.listen(0).unwrap();
        let addr = full.local_addr().unwrap();
        let mut queue = Vec::new();
        while let Ok(stream) = std::net::TcpStream::connect_timeout(&addr, 200 * MS) {
            queue.push(stream);
        }

        let looking = look(&Arc::new(Board::new(addr)));
        settle().await;
        let shown = fails_after(secs(5), looking).await;
        assert_eq!(shown, (Trouble::Unreachable, None));
    }
}

mod last_notes {
    use super::*;

    async fn fake(notes: Vec<u8>, acts: impl IntoIterator<Item = Act>) -> Fake {
        Fake::start_with_notes("127.0.0.1:0".parse().unwrap(), acts, notes).await
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_of_a_task_in_the_reply_is_its_last_note() {
        let reply = notes(&[
            (None, "on no task", Some(9)),
            (Some("t1"), "new", Some(7)),
            (Some("t2"), "other", None),
            (Some("t1"), "old", Some(8)),
        ]);
        let fake = fake(reply, [Act::Send(list("t1"))]).await;
        let snapshot = current(fake.board().look().await);
        let shown = snapshot.last_notes.as_ref().unwrap();
        assert!(shown.all);
        let note = |text: &str, received_at| TaskNote {
            text: text.to_owned(),
            author: "ann".to_owned(),
            received_at,
        };
        let expected = [("t1", note("new", Some(7))), ("t2", note("other", None))];
        let expected = expected.map(|(task, note)| (task.to_owned(), note));
        assert_eq!(shown.by_task, HashMap::from(expected));
    }

    /// An older server answers the new request with an error and gives the newest 200.
    /// At that limit there may be older notes that did not come.
    #[tokio::test(start_paused = true)]
    async fn a_reply_of_200_notes_may_not_be_all() {
        let old = line(
            r#"{"error":"bad request: unknown variant `list_last_notes`, expected one of `insert_note`, `insert_task` at line 1 column 18"}"#,
        );
        for (count, all) in [(0, true), (199, true), (200, false)] {
            let reply = notes(&vec![(Some("t1"), "x", None); count]);
            let fake = Fake::start_with_replies(
                "127.0.0.1:0".parse().unwrap(),
                [Act::Send(list("t1"))],
                old.clone(),
                reply,
            )
            .await;
            let snapshot = current(fake.board().look().await);
            assert_eq!(snapshot.last_notes.as_ref().unwrap().all, all, "{count}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_older_server_still_gives_its_newest_notes() {
        let old = line(
            r#"{"error":"bad request: unknown variant `list_last_notes`, expected one of `insert_note`, `insert_task` at line 1 column 18"}"#,
        );
        let recent = notes(&[(Some("t1"), "new", Some(7))]);
        let fake = Fake::start_with_replies(
            "127.0.0.1:0".parse().unwrap(),
            [Act::Send(list("t1"))],
            old,
            recent,
        )
        .await;
        let snapshot = current(fake.board().look().await);
        let shown = snapshot.last_notes.as_ref().unwrap();
        assert!(shown.all);
        assert_eq!(shown.by_task["t1"].text, "new");
        assert_eq!(shown.by_task["t1"].received_at, Some(7));
    }

    #[tokio::test(start_paused = true)]
    async fn the_new_request_gives_the_last_note_of_every_task() {
        for count in [0, 199, 200, 500] {
            let reply = notes(&vec![(Some("t1"), "x", None); count]);
            let fake = fake(reply, [Act::Send(list("t1"))]).await;
            let snapshot = current(fake.board().look().await);
            assert!(snapshot.last_notes.as_ref().unwrap().all, "{count}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_error_instead_of_notes_leaves_the_tasks_and_the_connection() {
        for reply in [
            r#"{"error":"bad request: unknown variant `list_recent_notes`"}"#,
            r#"{"error":"bad request: unknown variant `list_last_notes`"}"#,
            r#"{"error":"no","code":"invalid"}"#,
            "{}",
            r#"{"notes":[{"id":"n"}]}"#,
            "not JSON",
        ] {
            let fake = fake(line(reply), ["t1", "t2"].map(|id| Act::Send(list(id)))).await;
            let board = fake.board();
            for id in ["t1", "t2"] {
                let snapshot = current(board.look().await);
                assert_eq!(ids(&snapshot), [id], "{reply}");
                assert_eq!(snapshot.last_notes, None, "{reply}");
                advance(secs(5)).await;
            }
            assert_eq!(fake.requests(), [1, 1], "{reply}");
        }
    }

    /// The rest of the reply may still come, so the next read needs a new connection.
    #[tokio::test(start_paused = true)]
    async fn too_many_bytes_of_notes_leave_the_tasks() {
        let long = "a".repeat(MAX_READ);
        let reply = notes(&[(Some("t1"), &long, None)]);
        let fake = fake(reply, ["t1", "t2"].map(|id| Act::Send(list(id)))).await;
        let board = fake.board();
        for id in ["t1", "t2"] {
            let snapshot = current(board.look().await);
            assert_eq!(ids(&snapshot), [id]);
            assert_eq!(snapshot.last_notes, None);
            advance(secs(5)).await;
        }
        assert_eq!(fake.requests(), [1, 2]);
    }

    /// The page does not wait long for notes, and they never outlast the read.
    #[tokio::test(start_paused = true)]
    async fn notes_that_hang_end_with_the_read() {
        let mut fake = fake(
            Vec::new(),
            [
                Act::SendAfter(secs(4), list("t1")),
                Act::Send(list("t2")),
                Act::SendAfter(secs(9), list("t3")),
            ],
        )
        .await;
        let board = fake.board();
        for (request, id, tasks_after, over_after) in [
            (1, "t1", secs(4), secs(6)),
            (2, "t2", Duration::ZERO, secs(2)),
            (3, "t3", secs(9), secs(10)),
        ] {
            let looking = look(&board);
            fake.arrived(request).await;
            settle().await;
            advance(tasks_after).await;
            settle().await;
            advance(over_after - tasks_after - MS).await;
            settle().await;
            assert!(!looking.is_finished(), "too early");
            advance(MS).await;
            settle().await;
            assert!(looking.is_finished(), "too late");
            let snapshot = current(looking.await.unwrap());
            assert_eq!(ids(&snapshot), [id]);
            assert_eq!(snapshot.last_notes, None);
            advance(secs(5)).await;
        }
        assert_eq!(fake.requests(), [1, 2, 3]);
    }

    /// The second request gets what is left of the notes' time, not a time of its own.
    #[tokio::test(start_paused = true)]
    async fn an_older_server_that_hangs_ends_within_the_same_time() {
        let _clock = StoppedClock::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let board = Arc::new(Board::new(listener.local_addr().unwrap()));
        let (record, mut seen) = watch::channel(0);
        tokio::spawn(async move {
            let mut stream = BufReader::new(listener.accept().await.unwrap().0);
            let mut request = String::new();
            while matches!(stream.read_line(&mut request).await, Ok(1..)) {
                record.send_modify(|requests| *requests += 1);
                if request.contains("list_tasks") {
                    stream.write_all(&list("t1")).await.unwrap();
                } else if request.contains("list_last_notes") {
                    sleep(secs(1)).await;
                    let old = r#"{"error":"bad request: unknown variant `list_last_notes`"}"#;
                    stream.write_all(&line(old)).await.unwrap();
                }
                request.clear();
            }
        });
        let looking = look(&board);
        seen.wait_for(|requests| *requests == 2).await.unwrap();
        settle().await;
        advance(secs(1)).await;
        seen.wait_for(|requests| *requests == 3).await.unwrap();
        settle().await;
        advance(secs(1) - MS).await;
        settle().await;
        assert!(!looking.is_finished(), "too early");
        advance(MS).await;
        settle().await;
        assert!(looking.is_finished(), "too late");
        let snapshot = current(looking.await.unwrap());
        assert_eq!(ids(&snapshot), ["t1"]);
        assert_eq!(snapshot.last_notes, None);
    }

    #[tokio::test(start_paused = true)]
    async fn another_server_error_does_not_lead_to_the_older_request() {
        for reply in [
            r#"{"error":"database is locked"}"#,
            r#"{"error":"bad request: missing field `op`"}"#,
            r#"{"error":"bad request: unknown variant `list_recent_notes`"}"#,
        ] {
            let recent = notes(&[(Some("t1"), "new", Some(7))]);
            let fake = Fake::start_with_replies(
                "127.0.0.1:0".parse().unwrap(),
                [Act::Send(list("t1"))],
                line(reply),
                recent,
            )
            .await;
            let snapshot = current(fake.board().look().await);
            assert_eq!(snapshot.last_notes, None, "{reply}");
        }
    }
}

mod retry {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_kept_connection_that_has_died_is_replaced() {
        let kept = || Act::Send(list("t1"));
        for (acts, requests) in [
            // It dies before the second request, which the server therefore never sees.
            (vec![Act::Close(list("t1"))], vec![1, 2]),
            (vec![kept(), Act::Close(Vec::new())], vec![1, 1, 2]),
            (vec![kept(), Act::Close(part())], vec![1, 1, 2]),
            (vec![kept(), Act::Reset], vec![1, 1, 2]),
        ] {
            let fake = Fake::start(acts.into_iter().chain([Act::Send(list("t2"))])).await;
            let board = fake.board();
            assert_eq!(ids(&current(board.look().await)), ["t1"]);
            advance(secs(5)).await;
            assert_eq!(ids(&current(board.look().await)), ["t2"]);
            assert_eq!(fake.requests(), requests);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_connection_that_dies_is_not_tried_again() {
        let fake = Fake::start([
            Act::Close(part()),
            Act::Send(list("t1")),
            Act::Reset,
            Act::Close(Vec::new()),
        ])
        .await;
        let board = fake.board();
        assert_eq!(failed(board.look().await), (Trouble::Cut, None));
        assert_eq!(fake.requests(), [1]);

        advance(secs(5)).await;
        let last = current(board.look().await);
        advance(secs(5)).await;
        assert_eq!(failed(board.look().await), (Trouble::Cut, Some(last)));
        assert_eq!(fake.requests(), [1, 2, 2, 3]);
    }

    #[tokio::test(start_paused = true)]
    async fn both_attempts_share_the_10_seconds() {
        let mut fake = Fake::start([
            Act::Send(list("t1")),
            Act::CloseAfter(secs(6)),
            Act::Send(Vec::new()),
        ])
        .await;
        let board = fake.board();
        let last = current(board.look().await);
        advance(secs(5)).await;
        let looking = look(&board);
        fake.arrived(2).await;
        advance(secs(6)).await;
        fake.arrived(3).await;
        let shown = fails_after(secs(4), looking).await;
        assert_eq!(shown, (Trouble::Slow, Some(last)));
        assert_eq!(fake.requests(), [1, 1, 2]);
    }

    /// Any other failure ends the read, and the next one gets a new connection.
    #[tokio::test(start_paused = true)]
    async fn an_answer_that_is_no_use_is_not_asked_for_again() {
        for (act, trouble) in [
            (Act::Send(line(r#"{"error":"x"}"#)), Trouble::Refused),
            (Act::Send(line("{}")), Trouble::Wrong),
            (Act::Endless, Trouble::TooLarge),
        ] {
            let fake = Fake::start([Act::Send(list("t1")), act, Act::Send(list("t2"))]).await;
            let board = fake.board();
            let last = current(board.look().await);
            advance(secs(5)).await;
            assert_eq!(failed(board.look().await), (trouble, Some(last)));
            assert_eq!(fake.requests(), [1, 1]);
            advance(secs(5)).await;
            assert_eq!(ids(&current(board.look().await)), ["t2"]);
            assert_eq!(fake.requests(), [1, 1, 2]);
        }
    }
}

mod answers {
    use super::*;

    /// A whole reply of `length` bytes, not counting the end of the line.
    fn list_of(length: usize) -> Vec<u8> {
        let empty = list("").len() - 1;
        list(&"a".repeat(length - empty))
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_of_16_mib_is_read_and_one_byte_more_is_too_large() {
        assert_eq!(MAX_READ, 16 * 1024 * 1024);
        let fake = Fake::start([
            Act::Send(list_of(MAX_READ)),
            Act::Send(list_of(MAX_READ + 1)),
            Act::Endless,
        ])
        .await;
        let board = fake.board();
        let last = current(board.look().await);
        assert_eq!(last.tasks.len(), 1);
        for _ in 0..2 {
            advance(secs(5)).await;
            let shown = failed(board.look().await);
            assert_eq!(shown, (Trouble::TooLarge, Some(last.clone())));
        }
        assert_eq!(fake.requests(), [1, 1, 2]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_that_is_not_a_list_of_tasks_is_named() {
        for (reply, trouble) in [
            (r#"{"error":"the database is gone"}"#, Trouble::Refused),
            (r#"{"error":"no","code":"invalid"}"#, Trouble::Refused),
            (r#"{"error":7,"tasks":[]}"#, Trouble::Refused),
            ("", Trouble::Wrong),
            ("[]", Trouble::Wrong),
            ("{}", Trouble::Wrong),
            (r#"{"note":null}"#, Trouble::Wrong),
            (r#"{"tasks":null}"#, Trouble::Wrong),
            (r#"{"tasks":[{"id":"a"}]}"#, Trouble::Wrong),
            (r#"{"tasks":[]"#, Trouble::Wrong),
            ("HTTP/1.1 400 Bad Request\r", Trouble::Wrong),
            ("SSH-2.0-OpenSSH_9.6\r", Trouble::Wrong),
        ] {
            let fake = Fake::start([Act::Send(line(reply))]).await;
            let shown = failed(fake.board().look().await);
            assert_eq!(shown, (trouble, None), "{reply}");
        }
        // Not UTF-8. It is an answer, not a dead connection, so it is not asked for again.
        let fake = Fake::start([Act::Send(list("t1")), Act::Send(b"\"\xff\"\n".to_vec())]).await;
        let board = fake.board();
        board.look().await;
        advance(secs(5)).await;
        assert_eq!(failed(board.look().await).0, Trouble::Wrong);
        assert_eq!(fake.requests(), [1, 1]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_board_without_tasks_is_not_a_failure() {
        let fake = Fake::start([Act::Send(line(r#"{"tasks":[]}"#))]).await;
        assert_eq!(current(fake.board().look().await).tasks, []);
    }
}

mod away {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn the_last_good_copy_stays_until_the_server_is_back() {
        let fake = Fake::start([Act::Send(list("t1"))]).await;
        let board = fake.board();
        let last = current(board.look().await);
        let addr = fake.stop().await;

        let _clock = StoppedClock::new();
        for minutes in 1..=6 {
            advance(secs(60)).await;
            let (trouble, shown) = failed(board.look().await);
            let shown = shown.unwrap();
            assert_eq!(trouble, Trouble::Unreachable);
            assert!(Arc::ptr_eq(&shown, &last));
            assert_eq!(shown.began.elapsed(), secs(60 * minutes));
        }

        let fake = Fake::start_at(addr, [Act::Send(list("t2"))]).await;
        advance(secs(5)).await;
        assert_eq!(ids(&current(board.look().await)), ["t2"]);
        assert_eq!(fake.requests(), [1]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_was_never_there_leaves_nothing_to_show() {
        let addr = Fake::start([]).await.stop().await;
        let _clock = StoppedClock::new();
        let board = Board::new(addr);
        for _ in 0..2 {
            assert_eq!(failed(board.look().await), (Trouble::Unreachable, None));
            advance(secs(5)).await;
        }
    }

    #[test]
    fn each_trouble_has_its_words() {
        for (trouble, text) in [
            (Trouble::Unreachable, "Cannot reach the board"),
            (
                Trouble::Cut,
                "Cannot read the whole board: the connection was lost",
            ),
            (
                Trouble::Slow,
                "Cannot read the whole board: the server took too long",
            ),
            (Trouble::TooLarge, "Cannot read the whole board: too large"),
            (
                Trouble::Refused,
                "Cannot read the whole board: the server reported an error",
            ),
            (
                Trouble::Wrong,
                "Cannot read the whole board: the server did not answer with tasks",
            ),
        ] {
            assert_eq!(trouble.text(), text);
        }
    }
}

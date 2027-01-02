//! The whole way over real sockets: a browser's request, the page, a hand-written server.

mod tasks;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use harbormaster_dashboard::http::{Content, Route, Status, response_head};
use harbormaster_dashboard::listener::{Limits, Listener};
use harbormaster_dashboard::site::Site;
use tasks::{NoteRow, Row, list, open, string};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::{advance, pause, resume, timeout};

const LONG: Duration = Duration::from_secs(30);
const LIST_TASKS: &str = "{\"op\":\"list_tasks\"}\n";
const LAST_NOTES: &str = "{\"limit\":200,\"op\":\"list_recent_notes\"}\n";

/// A server that gives the same answers until it is told others: one for the tasks, and
/// one for the notes.
struct Fake {
    addr: SocketAddr,
    answer: Arc<Mutex<String>>,
    notes: Arc<Mutex<String>>,
    requests: Arc<Mutex<Vec<String>>>,
    server: JoinHandle<()>,
}

impl Fake {
    async fn start(answer: String) -> Self {
        Self::start_at("127.0.0.1:0".parse().unwrap(), answer).await
    }

    async fn start_at(addr: SocketAddr, answer: String) -> Self {
        let listener = TcpListener::bind(addr).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let answer = Arc::new(Mutex::new(answer));
        let notes = Arc::new(Mutex::new(notes(&[])));
        let requests = Arc::default();
        let server = tokio::spawn(serve(
            listener,
            Arc::clone(&answer),
            Arc::clone(&notes),
            Arc::clone(&requests),
        ));
        Self {
            addr,
            answer,
            notes,
            requests,
            server,
        }
    }

    fn answer(&self, answer: String) {
        *self.answer.lock().unwrap() = answer;
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    async fn stop(self) {
        self.server.abort();
        assert!(self.server.await.unwrap_err().is_cancelled());
    }
}

async fn serve(
    listener: TcpListener,
    answer: Arc<Mutex<String>>,
    notes: Arc<Mutex<String>>,
    requests: Arc<Mutex<Vec<String>>>,
) {
    loop {
        let mut stream = BufReader::new(listener.accept().await.unwrap().0);
        loop {
            let mut request = String::new();
            if !matches!(stream.read_line(&mut request).await, Ok(1..)) {
                break;
            }
            let answer = if request == LAST_NOTES {
                &notes
            } else {
                &answer
            };
            requests.lock().unwrap().push(request);
            let answer = answer.lock().unwrap().clone();
            if stream.write_all(answer.as_bytes()).await.is_err() {
                break;
            }
        }
    }
}

/// The reply to `list_recent_notes` with the note of each row that has one.
fn notes(rows: &[Row<'_>]) -> String {
    let notes: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            let note = row.note?;
            Some(format!(
                r#"{{"id":"n","ts":0,"author":{},"kind":"note","task":{},"received_at":{},"body_start":{},"body_bytes":0}}"#,
                string(note.author),
                string(row.id),
                note.received_at.map_or("null".to_owned(), |n| n.to_string()),
                string(note.text),
            ))
        })
        .collect();
    format!("{{\"notes\":[{}]}}\n", notes.join(","))
}

/// The dashboard for the server at `server`.
async fn dashboard(server: SocketAddr) -> SocketAddr {
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap(), Limits::default())
        .await
        .unwrap();
    let addr = listener.local_addr();
    let site = Arc::new(Site::new(server));
    tokio::spawn(listener.serve(move |route| {
        let site = Arc::clone(&site);
        async move { site.reply(route).await }
    }));
    addr
}

async fn send(addr: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    timeout(LONG, stream.read_to_string(&mut reply))
        .await
        .expect("the connection stayed open")
        .unwrap();
    reply
}

/// The body of the reply, whose head must be the one for `status` and that body.
#[track_caller]
fn body(reply: &str, status: Status, content: Content) -> &str {
    let (head, body) = reply.split_once("\r\n\r\n").unwrap();
    let expected = response_head(status, content, body.len());
    assert_eq!(format!("{head}\r\n\r\n"), expected);
    body
}

async fn get(addr: SocketAddr, path: &str, status: Status) -> String {
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n\r\n");
    let reply = send(addr, &request).await;
    body(&reply, status, Content::Html).to_owned()
}

/// Moves only the clock; the sockets then go on in real time.
async fn later(seconds: u64) {
    pause();
    advance(Duration::from_secs(seconds)).await;
    resume();
}

#[tokio::test]
async fn the_board_is_served_and_read_again() {
    let done = Row {
        state: "done",
        ..open("t2")
    };
    let fake = Fake::start(list(&[open("t1"), done])).await;
    let dashboard = dashboard(fake.addr).await;
    let page = get(dashboard, "/", Status::Ok).await;
    assert!(page.contains("<h2>Open <bdi>1</bdi></h2>"), "{page}");
    assert!(page.contains("<code><bdi>t1</bdi></code>"), "{page}");
    let page = get(dashboard, "/finished", Status::Ok).await;
    assert!(page.contains("<code><bdi>t2</bdi></code>"), "{page}");
    assert!(!page.contains("<code><bdi>t1</bdi></code>"), "{page}");
    assert_eq!(fake.requests(), [LIST_TASKS, LAST_NOTES]);

    fake.answer(list(&[open("t3")]));
    later(5).await;
    let page = get(dashboard, "/", Status::Ok).await;
    assert!(page.contains("<code><bdi>t3</bdi></code>"), "{page}");
    assert!(!page.contains("<code><bdi>t1</bdi></code>"), "{page}");
    let page = get(dashboard, "/finished", Status::Ok).await;
    assert!(!page.contains("<code>"), "{page}");
    assert_eq!(fake.requests(), [LIST_TASKS, LAST_NOTES].repeat(2));
}

/// The path that a page names for its refresh is the one it is served at.
#[tokio::test]
async fn the_refresh_of_a_page_loads_the_same_page() {
    let fake = Fake::start(list(&[open("t1")])).await;
    let dashboard = dashboard(fake.addr).await;
    for path in ["/", "/finished"] {
        let page = get(dashboard, path, Status::Ok).await;
        let (_, target) = page.split_once("content=\"30; url=").unwrap();
        let target = target.split('"').next().unwrap();
        assert_eq!(get(dashboard, target, Status::Ok).await, page);
    }
}

#[tokio::test]
async fn the_last_copy_stays_while_the_server_is_away() {
    let fake = Fake::start(list(&[open("t1")])).await;
    let addr = fake.addr;
    let dashboard = dashboard(addr).await;
    get(dashboard, "/", Status::Ok).await;
    fake.stop().await;
    for (wait, age) in [(65, "1 minute"), (300, "6 minutes")] {
        later(wait).await;
        let page = get(dashboard, "/", Status::Unavailable).await;
        let banner = "<p class=\"away\">Cannot reach the board. This is how it looked at ";
        assert!(page.contains(banner), "{page}");
        assert!(page.contains(&format!("<bdi>{age}</bdi> ago.")), "{page}");
        assert!(page.contains("<code><bdi>t1</bdi></code>"), "{page}");
        let page = get(dashboard, "/finished", Status::Unavailable).await;
        assert!(page.contains(banner), "{page}");
    }

    let fake = Fake::start_at(addr, list(&[open("t2")])).await;
    later(5).await;
    let page = get(dashboard, "/", Status::Ok).await;
    assert!(page.contains("<code><bdi>t2</bdi></code>"), "{page}");
    assert!(!page.contains("class=\"away\""), "{page}");
    assert_eq!(fake.requests(), [LIST_TASKS, LAST_NOTES]);
}

#[tokio::test]
async fn a_server_that_is_not_harbormaster_shows_nothing_of_its_answer() {
    for answer in ["<script>alert(1)</script>\n", "{\"error\":\"<b>x</b>\"}\n"] {
        let fake = Fake::start(answer.to_owned()).await;
        let page = get(dashboard(fake.addr).await, "/", Status::Unavailable).await;
        assert!(page.contains("<p class=\"away\">Cannot read"), "{page}");
        assert!(!page.contains("alert") && !page.contains("x</b>"), "{page}");
    }
}

/// No request of a browser causes any other request to the server. The newest notes come
/// with the tasks.
#[tokio::test]
async fn the_server_is_only_ever_asked_for_its_tasks() {
    let fake = Fake::start(list(&[open("t1")])).await;
    let dashboard = dashboard(fake.addr).await;
    let ask = |line: &str| {
        let request = format!("{line} HTTP/1.1\r\nHost: {dashboard}\r\n\r\n");
        async move { send(dashboard, &request).await }
    };
    let style = ask("GET /style.css").await;
    body(&style, Status::Ok, Content::Css);
    for line in ["GET /claim", "POST /", "DELETE /finished", "GET /?op=x"] {
        assert!(ask(line).await.starts_with("HTTP/1.1 40"), "{line}");
    }
    assert_eq!(fake.requests(), [""; 0]);

    for line in ["GET /", "HEAD /", "GET /finished"] {
        assert!(ask(line).await.starts_with("HTTP/1.1 200 "), "{line}");
        later(5).await;
    }
    assert_eq!(fake.requests(), [LIST_TASKS, LAST_NOTES].repeat(3));
}

#[tokio::test]
async fn a_hostile_board_arrives_as_text() {
    let text = "</bdi><script>alert(1)</script>\u{202e}\0";
    let fake = Fake::start(list(&[Row {
        title: text,
        state: text,
        owner: Some(text),
        ..open(text)
    }]))
    .await;
    let page = get(dashboard(fake.addr).await, "/", Status::Ok).await;
    let shown = "<bdi>&lt;/bdi&gt;&lt;script&gt;alert(1)&lt;/script&gt;\u{fffd}\u{fffd}</bdi>";
    assert_eq!(page.matches(shown).count(), 4, "{page}");
    assert_eq!(page.matches("alert").count(), 4, "{page}");
}

#[tokio::test]
async fn a_hostile_note_arrives_as_text() {
    let text = "</bdi><script>alert(1)</script>\u{202e}\0";
    let row = Row {
        note: Some(NoteRow {
            text,
            author: text,
            received_at: None,
        }),
        ..open("t1")
    };
    let fake = Fake::start(list(&[row])).await;
    *fake.notes.lock().unwrap() = notes(&[row]);
    let page = get(dashboard(fake.addr).await, "/", Status::Ok).await;
    let shown = "<bdi>&lt;/bdi&gt;&lt;script&gt;alert(1)&lt;/script&gt;\u{fffd}\u{fffd}</bdi>";
    assert_eq!(page.matches(shown).count(), 2, "{page}");
    assert_eq!(page.matches("alert").count(), 2, "{page}");
}

/// A page can be many MiB long, and up to 32 viewers may hold it at once.
#[tokio::test]
async fn viewers_of_the_same_copy_share_the_written_page() {
    let fake = Fake::start(list(&[open("t1")])).await;
    let site = Site::new(fake.addr);
    let first = site.reply(Route::Board).await.body;
    let other = site.reply(Route::Finished).await.body;
    assert_ne!(first, other);
    assert!(Arc::ptr_eq(&first, &site.reply(Route::Board).await.body));
    assert!(Arc::ptr_eq(&other, &site.reply(Route::Finished).await.body));

    later(5).await;
    assert!(!Arc::ptr_eq(&first, &site.reply(Route::Board).await.body));
}

//! A client that searches a big board does not hold up the others (ADR 0089).

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use crewlog::{Note, Snapshot, Store, Task, connect};
use harbormaster::{Server, WriterQueue};
use serde_json::{Value, json};

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A server with `board` in a new database. Its runtime has one thread, so nothing is
/// answered while a request keeps that busy.
fn serve(name: &str, option: &str, board: &Snapshot) -> (Folder, SocketAddr) {
    let dir = std::env::temp_dir().join(format!("hm-long-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let url = format!("turso://{}{option}", dir.join("crew.db").display());
    let board = board.clone();
    let (started, start) = mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let db = connect(&url).await.unwrap();
            db.restore(&board, 0).await.unwrap();
            let queue = WriterQueue::new(Arc::new(db));
            let server = Server::bind("127.0.0.1:0", queue).await.unwrap();
            started.send(server.local_addr()).unwrap();
            server.serve().await;
        });
    });
    (Folder(dir), start.recv().unwrap())
}

struct Client(BufReader<TcpStream>);

impl Client {
    /// It fails if a reply takes a minute.
    fn new(addr: SocketAddr) -> Self {
        let stream = TcpStream::connect(addr).unwrap();
        let limit = Some(Duration::from_secs(60));
        stream.set_read_timeout(limit).unwrap();
        Self(BufReader::new(stream))
    }

    fn send(&mut self, request: &Value) {
        let line = format!("{request}\n");
        self.0.get_mut().write_all(line.as_bytes()).unwrap();
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.0.read_line(&mut line).unwrap();
        line
    }

    fn ask(&mut self, request: &Value) -> Value {
        self.send(request);
        serde_json::from_str(&self.line()).unwrap()
    }
}

fn others_are_answered_during_a_search(name: &str, option: &str) {
    let mut board = Snapshot::default();
    board.tasks.push(Task::new("t", "work"));
    let long = Note::new("long", 0, "ann", "k", "a".repeat(8 << 20));
    board.notes.push(long);
    let (_folder, addr) = serve(name, option, &board);
    let (mut searcher, mut other) = (Client::new(addr), Client::new(addr));
    // At each letter of the note 40,000 more are compared before it is clear that it does
    // not match. These 300 thousand million steps take minutes on any machine, and the
    // search ends with the test.
    let pattern = format!("%{}_b%", "a".repeat(40_000));
    searcher.send(&json!({"op":"search_notes_pattern","pattern":pattern}));

    for i in 0..20 {
        let task = other.ask(&json!({"op":"get_task","id":"t"}));
        assert_eq!(task["task"]["title"], "work", "{task}");
        let note = json!({"op":"insert_note_on_task","id":format!("s{i}"),"ts":0,
            "author":"bob","kind":"k","body":"b","task":"t"});
        assert_eq!(other.ask(&note), json!({"ok":true}));
        assert_eq!(other.ask(&json!({"op":"count_notes"}))["count"], i + 2);
        let tasks = other.ask(&json!({"op":"list_tasks"}));
        assert_eq!(tasks["tasks"][0]["id"], "t", "{tasks}");
        let notes = other.ask(&json!({"op":"list_notes","task":"t"}));
        assert_eq!(notes["notes"][i]["body"], "b", "{notes}");
    }

    let searcher = searcher.0.get_mut();
    searcher.set_nonblocking(true).unwrap();
    let reply = searcher.read(&mut [0]).map_err(|e| e.kind());
    assert_eq!(reply, Err(ErrorKind::WouldBlock), "the search has ended");
}

#[test]
fn others_are_answered_during_a_search_in_plain_mode() {
    others_are_answered_during_a_search("plain", "");
}

#[test]
fn others_are_answered_during_a_search_in_mvcc_mode() {
    others_are_answered_during_a_search("mvcc", "?mvcc");
}

/// Long lists are made while they are sent, so their text is spelled out here.
#[test]
fn a_list_is_one_line_whatever_its_length() {
    let mut small = Snapshot::default();
    for id in ["t1", "t2"] {
        let mut task = Task::new(id, "work \"now\"");
        task.brief = Some("not in a list".into());
        small.tasks.push(task);
        let mut note = Note::new(format!("n-{id}"), 7, "ann", "k", "line 1\nline 2");
        note.task = Some("t1".into());
        small.notes.push(note);
    }
    let (_folder, addr) = serve("text", "", &small);
    let mut client = Client::new(addr);
    let mut text = |request: Value| {
        client.send(&request);
        client.line()
    };

    let task = |id: &str| {
        format!(
            "{{\"assignee\":null,\"blocked_by\":[],\"created_at\":null,\"created_by\":null,\"id\":\"{id}\",\
             \"lease_until\":null,\"owner\":null,\"repo\":null,\"state\":\"open\",\
             \"title\":\"work \\\"now\\\"\",\"updated_at\":null,\"version\":1}}"
        )
    };
    let note = |id: &str| {
        format!(
            "{{\"author\":\"ann\",\"body\":\"line 1\\nline 2\",\"id\":\"n-{id}\",\"kind\":\"k\",\
             \"received_at\":null,\"task\":\"t1\",\"ts\":7}}"
        )
    };
    let notes = format!("{{\"notes\":[{},{}]}}\n", note("t1"), note("t2"));
    let none = "{\"notes\":[]}\n";
    assert_eq!(
        text(json!({"op":"list_tasks"})),
        format!("{{\"tasks\":[{},{}]}}\n", task("t1"), task("t2"))
    );
    assert_eq!(
        text(json!({"op":"list_tasks","state":"done"})),
        "{\"tasks\":[]}\n"
    );
    assert_eq!(text(json!({"op":"list_notes","task":"t1"})), notes);
    assert_eq!(text(json!({"op":"list_notes","task":"t2"})), none);
    assert_eq!(text(json!({"op":"search_notes","keyword":"LINE 2"})), notes);
    assert_eq!(text(json!({"op":"search_notes","keyword":"line_2"})), none);
    assert_eq!(
        text(json!({"op":"search_notes_pattern","pattern":"line%"})),
        notes
    );
}

/// A client that asks for a long list and reads none of it does not hold up others.
#[test]
fn a_slow_reader_of_a_long_list_does_not_hold_up_others() {
    let mut board = Snapshot::default();
    board.tasks.push(Task::new("t", "work"));
    for i in 0..32 {
        let mut note = Note::new(format!("n{i}"), 0, "ann", "k", "a".repeat(256 << 10));
        note.task = Some("t".into());
        board.notes.push(note);
    }
    let (_folder, addr) = serve("slow-list", "", &board);
    let mut slow = Client::new(addr);
    slow.send(&json!({"op":"list_notes","task":"t"}));
    // Give the server time to fill this reader's socket, if it can.
    std::thread::sleep(Duration::from_millis(100));

    let mut other = Client::new(addr);
    for i in 0..20 {
        let task = other.ask(&json!({"op":"get_task","id":"t"}));
        assert_eq!(task["task"]["title"], "work", "{task}");
        let note = json!({"op":"insert_note_on_task","id":format!("s{i}"),"ts":0,
            "author":"bob","kind":"k","body":"b","task":"t"});
        assert_eq!(other.ask(&note), json!({"ok":true}));
        assert_eq!(other.ask(&json!({"op":"count_notes"}))["count"], i + 33);
        let tasks = other.ask(&json!({"op":"list_tasks"}));
        assert_eq!(tasks["tasks"][0]["id"], "t", "{tasks}");
    }
}

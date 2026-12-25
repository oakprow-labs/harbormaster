//! A client that searches a big board does not hold up the others (ADR 0089).

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use crewlog::{Note, Snapshot, Store, Task, connect};
use harbormaster::{Server, WriterQueue};
use serde_json::{Value, json};

const NOTES: usize = 60;
const LETTERS: usize = 8 * 1024;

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
    fn new(addr: SocketAddr) -> Self {
        Self(BufReader::new(TcpStream::connect(addr).unwrap()))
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

/// One open task, and notes of nothing but the letter `a`.
fn board() -> Snapshot {
    let mut board = Snapshot::default();
    board.tasks.push(Task::new("t", "work"));
    for i in 0..NOTES {
        let note = Note::new(format!("n{i:03}"), 0, "ann", "k", "a".repeat(LETTERS));
        board.notes.push(note);
    }
    board
}

fn others_are_answered_during_a_search(name: &str, option: &str) {
    let (_folder, addr) = serve(name, option, &board());
    let (mut searcher, mut other) = (Client::new(addr), Client::new(addr));
    // At each letter of a note 200 more are compared before it is clear that it does not
    // match, so this search reads little and takes long.
    let pattern = format!("%{}_b%", "a".repeat(200));
    searcher.send(&json!({"op":"search_notes_pattern","pattern":pattern}));
    let (found, find) = mpsc::channel();
    let searching = std::thread::spawn(move || found.send(searcher.line()).unwrap());

    let mut answered = 0;
    let reply = loop {
        if let Ok(reply) = find.try_recv() {
            break reply;
        }
        let task = other.ask(&json!({"op":"get_task","id":"t"}));
        assert_eq!(task["task"]["title"], "work", "{task}");
        let note = json!({"op":"insert_note","id":format!("s{answered}"),"ts":0,
            "author":"bob","kind":"k","body":"b"});
        assert_eq!(other.ask(&note), json!({"ok":true}));
        answered += 1;
    };

    searching.join().unwrap();
    assert_eq!(reply, "{\"notes\":[]}\n");
    assert!(answered >= 20, "only {answered} before the search");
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
            "{{\"assignee\":null,\"created_at\":null,\"created_by\":null,\"id\":\"{id}\",\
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

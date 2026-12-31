//! A backup file made and read row by row, with the same bytes as the whole of it at once.

use std::io::{self, BufReader, Read};
use std::sync::mpsc::channel;

use crewlog::{
    Failure, FailureEvent, FailureFile, Lesson, Link, Note, RepoLimit, Snapshot, SnapshotRow,
    Store, Task, TaskEnd, connect,
};
use harbormaster::backup::{self, Error, Reader, Writer};

/// Gives at most one line at a time and counts them.
struct OneLine<'a> {
    left: &'a [u8],
    lines: &'a mut usize,
}

impl Read for OneLine<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let end = self.left.iter().position(|b| *b == b'\n');
        let line = end.map_or(self.left.len(), |i| i + 1);
        let read = (&self.left[..line]).read(out)?;
        self.left = &self.left[read..];
        *self.lines += usize::from(read > 0);
        Ok(read)
    }
}

fn board() -> Snapshot {
    let mut board = Snapshot::default();
    let mut task = Task::new("t1", "work");
    task.state = "claimed".into();
    task.owner = Some("ann".into());
    task.version = 2;
    board.tasks.push(task);
    board.tasks.push(Task::new("t2", "wait"));
    board.links.push(Link::new("t2", "t1"));
    board
        .notes
        .push(Note::new("n1", 3, "ann", "handoff", "body\r\n"));
    board.repo_limits.push(RepoLimit::new("web", 1));
    board.task_ends.push(TaskEnd::new("old", 1, "failed"));
    let mut failure = Failure::new("f1", "t1", 2, "test", "ann", 4, "broke");
    failure.files.push(FailureFile::new("a.rs", "h", 1));
    board.failures.push(failure);
    board
        .failure_events
        .push(FailureEvent::new("e1", "f1", 5, "rerun", "bob", "ok"));
    board.lessons.push(Lesson::new(
        "l1",
        "f1",
        "web",
        vec!["a.rs".into()],
        "one\ntwo",
    ));
    board
}

fn file(board: &Snapshot) -> String {
    backup::lines(board, 5).map(Result::unwrap).collect()
}

#[test]
fn rows_are_read_before_the_whole_file_is_read() {
    let file = file(&board());
    let mut lines = 0;
    let input = OneLine {
        left: file.as_bytes(),
        lines: &mut lines,
    };
    let mut reader = Reader::new(BufReader::new(input)).unwrap();
    let first = reader.next_row().unwrap().unwrap();
    assert!(matches!(first, SnapshotRow::Task { .. }), "{first:?}");
    drop(reader);
    assert_eq!(lines, 2, "the first line and the first task");
}

/// So nobody may take a row for good before the reader has come to the end.
#[test]
fn damage_is_found_only_after_the_rows_were_given() {
    let file = file(&board()).replacen("work", "walk", 1);
    let mut reader = Reader::new(file.as_bytes()).unwrap();
    for _ in 0..8 {
        reader.next_row().unwrap().unwrap();
    }
    for _ in 0..2 {
        let end = reader.next_row();
        assert!(end.is_err(), "{end:?}");
    }
}

#[test]
fn the_end_comes_again_and_again() {
    let file = file(&board());
    let mut reader = Reader::new(file.as_bytes()).unwrap();
    while reader.next_row().unwrap().is_some() {}
    assert!(reader.next_row().unwrap().is_none());
    let counts = reader.summary().counts;
    assert_eq!((counts.tasks, counts.notes), (2, 1));
    assert_eq!((counts.repo_limits, counts.task_ends), (1, 1));
    assert_eq!((counts.failures, counts.failure_events), (1, 1));
    assert_eq!(counts.lessons, 1);
}

#[test]
fn a_missing_row_is_an_error_of_the_last_line() {
    let file = file(&board()).replacen("\"notes\":1", "\"notes\":2", 1);
    let mut reader = Reader::new(file.as_bytes()).unwrap();
    let error = loop {
        match reader.next_row() {
            Ok(Some(_)) => {}
            Ok(None) => panic!("the file was taken for good"),
            Err(e) => break e,
        }
    };
    assert!(matches!(error, Error::Count { .. }), "{error:?}");
}

#[tokio::test]
async fn streamed_rows_are_the_same_bytes_as_the_whole_file() {
    let db = connect("turso://:memory:").await.unwrap();
    db.restore(&board(), 5).await.unwrap();
    let expected = file(&db.snapshot().await.unwrap());

    let (given, taken) = channel();
    let take = move |row| {
        given.send(row).unwrap();
        Ok(())
    };
    db.snapshot_rows(take).await.unwrap();
    let (mut writer, mut text) = Writer::start(5).unwrap();
    for row in taken {
        text += &writer.row(row).unwrap();
    }
    text += &writer.end().unwrap();
    assert_eq!(text, expected);
}

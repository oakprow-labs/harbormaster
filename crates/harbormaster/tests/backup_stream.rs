//! The backup stream: rows are read and written one at a time, in the same bytes as a
//! whole-file backup.

use std::io::{self, BufReader, Read};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};

use crewlog::{
    Failure, FailureEvent, FailureFile, Lesson, Link, Note, RepoLimit, Snapshot, Store, Task,
    TaskEnd, connect,
};
use harbormaster::backup;
use tokio::io::AsyncWrite;

#[derive(Default)]
struct VecWriter(Vec<u8>);

impl AsyncWrite for VecWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.0.extend_from_slice(buf);
        Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// A reader that hands out at most one line per read, and counts the reads.
struct OneLine {
    data: Vec<u8>,
    pos: usize,
    reads: Arc<AtomicUsize>,
}

impl Read for OneLine {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() || out.is_empty() {
            return Ok(0);
        }
        self.reads.fetch_add(1, Ordering::SeqCst);
        let left = &self.data[self.pos..];
        let end = left
            .iter()
            .position(|&b| b == b'\n')
            .map_or(left.len(), |i| i + 1);
        let n = end.min(out.len());
        out[..n].copy_from_slice(&left[..n]);
        self.pos += n;
        Ok(n)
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

#[test]
fn rows_are_read_before_the_whole_file_is_read() {
    let file: String = backup::lines(&board(), 5).map(Result::unwrap).collect();
    let total = file.lines().count();
    let reads = Arc::new(AtomicUsize::new(0));
    let input = OneLine {
        data: file.into_bytes(),
        pos: 0,
        reads: Arc::clone(&reads),
    };
    let mut reader = backup::Reader::new(BufReader::new(input)).unwrap();
    let first = reader.next().unwrap().unwrap();
    assert!(matches!(first, crewlog::SnapshotRow::Task { .. }));
    let read = reads.load(Ordering::SeqCst);
    assert!(
        read < total,
        "read {read} of {total} lines before the first row"
    );
    for row in reader {
        row.unwrap();
    }
}

#[tokio::test]
async fn streamed_rows_are_the_same_bytes_as_the_whole_file() {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let board = board();
    db.restore(&board, 5).await.unwrap();
    let snapshot = db.snapshot().await.unwrap();
    let expected: String = backup::lines(&snapshot, 77).map(Result::unwrap).collect();
    let mut out = VecWriter::default();
    let rows = db.snapshot_rows().await.unwrap();
    backup::stream(rows, 77, &mut out).await.unwrap();
    assert_eq!(String::from_utf8(out.0).unwrap(), expected);
    let summary = backup::validate(expected.as_bytes()).unwrap();
    assert_eq!((summary.tasks, summary.notes), (2, 1));
    assert_eq!(
        (summary.repo_limits, summary.task_ends, summary.failures),
        (1, 1, 1)
    );
    assert_eq!((summary.failure_events, summary.lessons), (1, 1));
}

#[test]
fn a_file_whose_rows_are_in_another_order_still_restores() {
    let mut unsorted = Snapshot::default();
    unsorted.tasks.push(Task::new("z", "work"));
    unsorted.tasks.push(Task::new("a", "work"));
    unsorted
        .notes
        .push(Note::new("n2", 1, "ann", "handoff", "later"));
    unsorted
        .notes
        .push(Note::new("n1", 1, "ann", "handoff", "first"));
    let file: String = backup::lines(&unsorted, 5).map(Result::unwrap).collect();
    assert!(!backup::validate(file.as_bytes()).unwrap().in_order);
    let sorted = board();
    let sorted: String = backup::lines(&sorted, 5).map(Result::unwrap).collect();
    assert!(backup::validate(sorted.as_bytes()).unwrap().in_order);

    let dir = std::env::temp_dir().join(format!("hm_stream_order_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("board");
    std::fs::write(&path, &file).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_harbormaster"))
        .args(["restore", path.to_str().unwrap(), "turso://:memory:"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let told = String::from_utf8(out.stdout).unwrap();
    assert!(told.contains("2 tasks and 2 notes"), "{told}");
    let _ = std::fs::remove_dir_all(&dir);
}

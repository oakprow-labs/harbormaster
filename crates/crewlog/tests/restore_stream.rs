//! `Store::restore_rows`: rows are read and written one at a time, and a source that
//! fails halfway leaves the target unchanged.

use crewlog::{RestoreRows, Snapshot, SnapshotRow, Store};

#[allow(dead_code)]
mod place;
use place::Place;

struct Rows {
    rows: Vec<SnapshotRow>,
    at: usize,
    fail_after: Option<usize>,
}

impl RestoreRows for Rows {
    fn next_row(&mut self) -> Result<Option<SnapshotRow>, String> {
        if self.fail_after == Some(self.at) {
            return Err("cut off".into());
        }
        let row = self.rows.get(self.at).cloned();
        if row.is_some() {
            self.at += 1;
        }
        Ok(row)
    }
    fn rewind(&mut self) -> Result<(), String> {
        self.at = 0;
        Ok(())
    }
}

async fn rows_of(board: &Snapshot) -> Vec<SnapshotRow> {
    let source = Place::all("stream-src").remove(0).store().await;
    source.restore(board, 10).await.unwrap();
    let mut rows = source.snapshot_rows().await.unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await {
        out.push(row.unwrap());
    }
    out
}

#[tokio::test]
async fn rows_restore_to_the_same_board_and_a_failure_keeps_nothing() {
    let mut board = Snapshot::default();
    let mut task = crewlog::Task::new("t", "work");
    task.version = 2;
    board.tasks.push(task);
    board
        .notes
        .push(crewlog::Note::new("n", 1, "ann", "handoff", "body"));
    board.repo_limits.push(crewlog::RepoLimit::new("web", 1));
    let rows = rows_of(&board).await;
    for place in Place::all("stream") {
        let s = place.unmigrated().await;
        let mut cut = Rows {
            rows: rows.clone(),
            at: 0,
            fail_after: Some(1),
        };
        assert!(
            s.restore_rows(&mut cut, 20).await.is_err(),
            "{}",
            place.name()
        );
        assert!(
            place.columns().await.is_empty(),
            "{}: a failed source made tables",
            place.name()
        );

        let mut good = Rows {
            rows: rows.clone(),
            at: 0,
            fail_after: None,
        };
        s.restore_rows(&mut good, 20).await.unwrap();
        let got = s.snapshot().await.unwrap();
        assert_eq!(got.tasks.len(), 1, "{}", place.name());
        assert_eq!(got.notes.len(), 1, "{}", place.name());
        assert_eq!(got.repo_limits.len(), 1, "{}", place.name());
        assert!(got.tasks[0].version >= 20_000, "{}", place.name());
    }
}

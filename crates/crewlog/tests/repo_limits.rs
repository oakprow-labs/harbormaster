//! The limit on how many tasks of one repo may be claimed at once (ADR 0066). Each test
//! runs on every database in `place`.

use crewlog::{Note, SCHEMA_NUMBER, Store};

mod place;

use place::Place;

/// What `0.2.0-alpha.2` leaves, in types that both databases know.
const ALPHA_2: [&str; 6] = [
    "CREATE TABLE notes (id TEXT PRIMARY KEY, ts BIGINT NOT NULL, author TEXT NOT NULL,
     kind TEXT NOT NULL, body TEXT NOT NULL, task TEXT, received_at BIGINT)",
    "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
     owner TEXT, version BIGINT NOT NULL, lease_until BIGINT, repo TEXT, assignee TEXT,
     created_by TEXT, created_at BIGINT, updated_at BIGINT, brief TEXT)",
    "CREATE TABLE schema_version (id INTEGER PRIMARY KEY, version BIGINT NOT NULL)",
    "INSERT INTO schema_version VALUES (1, 2)",
    "INSERT INTO tasks VALUES
     ('t1', 'x', 'claimed', 'pc/ann', 3, 130, 'web', 'pc', 'lead', 10, 100, 'do this'),
     ('t2', 'x', 'open', NULL, 0, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
    "INSERT INTO notes VALUES ('n1', 7, 'pc/ann', 'handoff', 'keep me', 't1', 101)",
];

async fn columns(place: &Place) -> Vec<(String, String, bool)> {
    let all = place.columns().await;
    all.into_iter()
        .map(|c| (c.table, c.name, c.is_text))
        .collect()
}

#[tokio::test]
async fn an_upgrade_from_alpha_2_adds_an_empty_table_and_keeps_every_row() {
    for place in Place::all("alpha_2") {
        let s = place.unmigrated().await;
        place.sql(&ALPHA_2.map(str::to_owned)).await;
        let before = columns(&place).await;
        let t1 = s.get_task("t1").await.unwrap().unwrap();
        let n1 = s.get_note("n1").await.unwrap().unwrap();

        s.migrate().await.unwrap();
        drop(s);
        let s = place.store().await;

        let name = place.name();
        assert_eq!(SCHEMA_NUMBER, 3);
        let mut after = columns(&place).await;
        assert_eq!(after.len(), before.len() + 2, "{name}");
        after.retain(|c| !before.contains(c));
        let limits = [("repo", true), ("max_claims", false)]
            .map(|(column, is_text)| ("repo_limits".to_owned(), column.to_owned(), is_text));
        assert_eq!(after, limits, "{name}");

        let board = s.snapshot().await.unwrap();
        assert_eq!((t1.version, t1.brief.as_deref()), (3, Some("do this")));
        assert_eq!(board.tasks[0], t1, "{name}");
        assert_eq!(board.tasks[1].id, "t2", "{name}");
        let mut kept = Note::new("n1", 7, "pc/ann", "handoff", "keep me");
        (kept.task, kept.received_at) = (Some("t1".into()), Some(101));
        assert_eq!((n1, board.notes), (kept.clone(), vec![kept]), "{name}");
        assert!(board.repo_limits.is_empty(), "{name}");
    }
}

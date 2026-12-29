//! Cancelling a task (ADR 0068). Each test runs on every database in `place`, and on a
//! Postgres store that holds its database, as a server's does.

use crewlog::{Db, Error, Link, NewTask, Note, RepoLimit, SCHEMA_NUMBER, Snapshot, Store, Task};

mod place;

use place::Place;

/// What a build with the links leaves, in types that both databases know.
const NUMBER_4: [&str; 6] = [
    "CREATE TABLE notes (id TEXT PRIMARY KEY, ts BIGINT NOT NULL, author TEXT NOT NULL,
     kind TEXT NOT NULL, body TEXT NOT NULL, task TEXT, received_at BIGINT)",
    "CREATE TABLE tasks (id TEXT PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL,
     owner TEXT, version BIGINT NOT NULL, lease_until BIGINT, repo TEXT, assignee TEXT,
     created_by TEXT, created_at BIGINT, updated_at BIGINT, brief TEXT)",
    "CREATE TABLE repo_limits (repo TEXT PRIMARY KEY, max_claims BIGINT NOT NULL)",
    "CREATE TABLE task_blockers (task TEXT NOT NULL, blocker TEXT NOT NULL,
     PRIMARY KEY (task, blocker))",
    "CREATE TABLE schema_version (id INTEGER PRIMARY KEY, version BIGINT NOT NULL)",
    "INSERT INTO schema_version VALUES (1, 4)",
];

async fn boards(test: &str) -> Vec<(Place, Db)> {
    let mut boards = Vec::new();
    for held in [false, true] {
        for place in Place::all(test) {
            if held && !matches!(place, Place::Postgres { .. }) {
                continue;
            }
            let s = place.store().await;
            if held {
                s.hold().await.unwrap();
            }
            boards.push((place, s));
        }
    }
    boards
}

async fn get(s: &Db, id: &str) -> Task {
    s.get_task(id).await.unwrap().unwrap()
}

/// A task with a repo, an assignee, a maker and a brief, made at second 1.
fn full(id: &str) -> NewTask {
    let mut new = NewTask::new(id, "x", "lead");
    new.repo = Some("web".into());
    new.assignee = Some("pc".into());
    new.brief = Some("do this".into());
    new
}

async fn make(s: &Db, new: &NewTask) {
    assert!(s.create_task(new, 1).await.unwrap().created);
}

/// What `cancel_task` at second 500 leaves of `before`.
fn cancelled(before: &Task) -> Task {
    let mut t = before.clone();
    t.state = "cancelled".into();
    t.owner = None;
    t.lease_until = None;
    t.version += 1;
    t.updated_at = Some(500);
    t
}

/// Cancels `id` at its version and second 500, and checks that nothing else changed.
async fn cancel(s: &Db, id: &str, name: &str) {
    let before = get(s, id).await;
    assert!(
        s.cancel_task(id, before.version, 500).await.unwrap(),
        "{name} {id}"
    );
    assert_eq!(get(s, id).await, cancelled(&before), "{name}");
}

/// `cancel_task` answers false and nothing changes.
async fn refused(s: &Db, id: &str, version: i64, now: i64, name: &str) {
    let before = s.snapshot().await.unwrap();
    assert!(
        !s.cancel_task(id, version, now).await.unwrap(),
        "{name} {id}"
    );
    assert_eq!(s.snapshot().await.unwrap(), before, "{name} {id}");
}

#[tokio::test]
async fn a_task_that_nobody_holds_can_be_cancelled_whatever_stands_in_a_claims_way() {
    for (place, s) in boards("cancel_open").await {
        let name = place.name();
        for id in ["open", "addressed", "paused", "blocker"] {
            make(&s, &full(id)).await;
        }
        s.insert_task("bare", "x", 0).await.unwrap();
        let mut waiting = full("waiting");
        waiting.blocked_by = vec!["blocker".into()];
        make(&s, &waiting).await;
        s.set_repo_limit("web", Some(0)).await.unwrap();
        assert_eq!(get(&s, "waiting").await.state, "waiting");

        for id in ["open", "addressed", "paused", "waiting", "bare"] {
            cancel(&s, id, name).await;
        }
        let t = get(&s, "waiting").await;
        assert_eq!(t.blocked_by.len(), 1, "{name}");
        assert_eq!(t.blocked_by[0].state, "open", "{name}");
    }
}

#[tokio::test]
async fn a_claim_can_be_cancelled_from_the_second_its_lease_ends() {
    for (place, s) in boards("cancel_claim").await {
        let name = place.name();
        make(&s, &full("t")).await;
        assert!(
            s.claim_task_leased("t", "pc/ann", 0, 100, 30)
                .await
                .unwrap()
        );
        for now in [100, 129] {
            refused(&s, "t", 1, now, name).await;
        }
        for version in [0, 2] {
            refused(&s, "t", version, 500, name).await;
        }
        assert!(s.cancel_task("t", 1, 130).await.unwrap(), "{name}");
        let t = get(&s, "t").await;
        assert_eq!(
            (
                t.state.as_str(),
                t.owner,
                t.version,
                t.lease_until,
                t.updated_at
            ),
            ("cancelled", None, 2, None, Some(130)),
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_live_claim_without_an_end_and_a_finished_task_are_not_cancelled() {
    for (place, s) in boards("cancel_refused").await {
        let name = place.name();
        for id in ["done", "failed", "endless", "open", "gone"] {
            s.insert_task(id, "x", 0).await.unwrap();
        }
        for (id, how) in [("done", "done"), ("failed", "failed")] {
            assert!(s.claim_task_leased(id, "ann", 0, 100, 30).await.unwrap());
            assert!(s.finish_task(id, "ann", 1, 101, how).await.unwrap());
        }
        assert!(
            s.claim_task_leased("endless", "ann", 0, 100, 30)
                .await
                .unwrap()
        );
        place
            .sql(&["UPDATE tasks SET lease_until = NULL WHERE id = 'endless'".into()])
            .await;
        cancel(&s, "gone", name).await;

        for id in ["done", "failed", "endless"] {
            refused(&s, id, 1, i64::MAX, name).await;
        }
        refused(&s, "gone", 1, 500, name).await;
        refused(&s, "open", 1, 500, name).await;
        refused(&s, "no such task", 0, 500, name).await;
    }
}

#[tokio::test]
async fn a_cancelled_task_is_final_for_every_holder_and_claimer() {
    for (place, s) in boards("cancel_final").await {
        let name = place.name();
        make(&s, &full("t")).await;
        assert!(
            s.claim_task_leased("t", "pc/ann", 0, 100, 30)
                .await
                .unwrap()
        );
        assert!(s.cancel_task("t", 1, 130).await.unwrap(), "{name}");
        let before = s.snapshot().await.unwrap();

        // At a second at which the claim was still live, as by a clock that is behind.
        for version in [1, 2] {
            let note = Note::new("n", 1, "pc/ann", "k", "x");
            let writes = [
                s.renew_lease("t", "pc/ann", version, 110, 30).await,
                s.finish_task("t", "pc/ann", version, 110, "done").await,
                s.finish_task("t", "pc/ann", version, 110, "failed").await,
                s.release_task("t", "pc/ann", version, 110).await,
                s.insert_note_fenced(&note, "t", "pc/ann", version, 110)
                    .await,
                s.claim_task_leased("t", "pc/bob", version, 500, 30).await,
                s.reclaim_expired("t", "pc/bob", version, 500, 30).await,
                s.assign_task("t", None, version, 500).await,
            ];
            for (i, wrote) in writes.into_iter().enumerate() {
                assert!(!wrote.unwrap(), "{name} write {i} at {version}");
            }
        }
        assert_eq!(s.snapshot().await.unwrap(), before, "{name}");
    }
}

#[tokio::test]
async fn a_cancelled_blocker_keeps_the_tasks_behind_it_waiting_until_it_is_unlinked() {
    for (place, s) in boards("cancel_blocker").await {
        let name = place.name();
        s.insert_task("b", "x", 0).await.unwrap();
        let mut new = NewTask::new("t", "x", "lead");
        new.blocked_by = vec!["b".into()];
        make(&s, &new).await;
        cancel(&s, "b", name).await;

        let t = get(&s, "t").await;
        assert_eq!((t.state.as_str(), t.version), ("waiting", 0), "{name}");
        assert_eq!(t.blocked_by[0].state, "cancelled", "{name}");
        match s.claim_task_leased("t", "ann", 0, 500, 30).await {
            Err(Error::Refused { code, message }) => {
                assert_eq!(code, "waiting", "{name}");
                assert_eq!(message, "t is waiting for b (cancelled)", "{name}");
            }
            other => panic!("{name}: {other:?}"),
        }
        assert!(s.remove_blocker("t", "b").await.unwrap(), "{name}");
        assert!(s.claim_task_leased("t", "ann", 0, 500, 30).await.unwrap());
    }
}

#[tokio::test]
async fn a_cancelled_task_is_listed_as_cancelled_and_its_repo_has_no_work_from_it() {
    for (place, s) in boards("cancel_lists").await {
        let name = place.name();
        make(&s, &full("t")).await;
        let mut api = full("u");
        api.repo = Some("api".into());
        make(&s, &api).await;
        cancel(&s, "t", name).await;

        let ids = |tasks: Vec<Task>| tasks.into_iter().map(|t| t.id).collect::<Vec<_>>();
        let listed = s.list_tasks(Some("cancelled")).await.unwrap();
        assert_eq!(ids(listed), ["t"], "{name}");
        assert_eq!(ids(s.list_tasks(Some("open")).await.unwrap()), ["u"]);
        let repos: Vec<_> = s.list_repos(500).await.unwrap();
        let repos: Vec<_> = repos.into_iter().map(|r| r.repo).collect();
        assert_eq!(repos, ["api"], "{name}");
        // `web` has no unfinished task left, so a new one there is a new repo beside `api`.
        assert!(
            s.create_task(&full("v"), 501).await.unwrap().new_repo,
            "{name}"
        );

        // Now `web` and `api` have only cancelled tasks, so no repo is beside `docs`.
        cancel(&s, "u", name).await;
        cancel(&s, "v", name).await;
        let mut docs = full("w");
        docs.repo = Some("docs".into());
        assert!(!s.create_task(&docs, 502).await.unwrap().new_repo, "{name}");
    }
}

async fn columns(place: &Place) -> Vec<(String, String, bool)> {
    let all = place.columns().await;
    all.into_iter()
        .filter(|c| {
            !["task_ends", "failures", "failure_events", "lessons"].contains(&c.table.as_str())
        })
        .map(|c| (c.table, c.name, c.is_text))
        .collect()
}

/// Number 5 changed no table: it keeps a build that does not know `cancelled` out. Number 6
/// adds `task_ends` and changes no other one.
#[tokio::test]
async fn an_upgrade_from_the_links_keeps_every_row_and_table() {
    for place in Place::all("number_4") {
        let s = place.unmigrated().await;
        place.sql(&NUMBER_4.map(str::to_owned)).await;
        place
            .sql(&[
                "INSERT INTO tasks (id, title, state, version) VALUES ('t', 'x', 'open', 0)".into(),
                "INSERT INTO tasks (id, title, state, owner, version)
                 VALUES ('f', 'x', 'failed', 'ann', 4)"
                    .into(),
                "INSERT INTO task_blockers VALUES ('t', 'b')".into(),
                "INSERT INTO repo_limits VALUES ('web', 2)".into(),
            ])
            .await;
        let columns = columns(&place).await;
        for _ in 0..2 {
            s.migrate().await.unwrap();
        }
        let name = place.name();
        assert_eq!(SCHEMA_NUMBER, 7);
        assert_eq!(self::columns(&place).await, columns, "{name}");
        let board = s.snapshot().await.unwrap();
        assert_eq!(board.repo_limits, [RepoLimit::new("web", 2)], "{name}");
        assert_eq!(board.links, [Link::new("t", "b")], "{name}");
        let mut failed = Task::new("f", "x");
        (failed.state, failed.owner, failed.version) = ("failed".into(), Some("ann".into()), 4);
        assert_eq!(get(&s, "f").await, failed, "{name}");
        assert!(s.cancel_task("t", 0, 500).await.unwrap(), "{name}");
    }
}

/// A restore gives a cancelled task a new version, as it does to every task that is not
/// `done` or `failed`.
#[tokio::test]
async fn a_restore_keeps_a_cancelled_task_and_gives_it_a_new_version() {
    let mut board = Snapshot::default();
    let mut t = Task::new("t", "x");
    (t.state, t.version) = ("cancelled".into(), 2);
    board.tasks.push(t.clone());
    for (place, s) in boards("cancel_restore").await {
        s.restore(&board, 7).await.unwrap();
        t.version = 7000;
        assert_eq!(get(&s, "t").await, t, "{}", place.name());
        t.version = 2;
    }
}

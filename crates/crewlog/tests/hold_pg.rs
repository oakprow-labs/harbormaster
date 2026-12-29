//! `PgStore::hold`: one holder per set of tables. Needs `HARBORMASTER_TEST_PG_URL`,
//! as `pg_store.rs` does. A refusal takes the full 10 seconds. The `Store` contract
//! is run on a holder in `pg_store.rs`.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crewlog::{Error, NewTask, Note, PgStore, Snapshot, Store};
use sqlx::postgres::PgConnection;
use sqlx::{AssertSqlSafe, Connection};

static NEXT: AtomicU32 = AtomicU32::new(0);

const IN_USE: &str = "another harbormaster server is using this database";

/// "HARB" in ASCII. Every version has to ask for the same lock, so this number is
/// written out here and must never change.
const LOCK_CLASS: i32 = 1_212_240_450;

struct Schema {
    url: String,
    name: String,
}

impl Schema {
    async fn new() -> Option<Self> {
        let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
            assert!(
                std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
                "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
            );
            eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
            return None;
        };
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let name = format!("hold_{}_{n}", std::process::id());
        let mut raw = PgConnection::connect(&url).await.unwrap();
        sqlx::query(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {name} CASCADE"
        )))
        .execute(&mut raw)
        .await
        .unwrap();
        Some(Self { url, name })
    }

    async fn store(&self) -> PgStore {
        PgStore::open_in_schema(&self.url, &self.name)
            .await
            .unwrap()
    }

    async fn held_store(&self) -> PgStore {
        let s = self.store().await;
        s.hold().await.unwrap();
        s.migrate().await.unwrap();
        s
    }

    /// The Postgres process that has this schema's lock, read from outside the store.
    async fn holder(&self) -> Option<i32> {
        let mut raw = PgConnection::connect(&self.url).await.unwrap();
        sqlx::query_scalar(
            "SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND granted
             AND classid = $1::int8::oid AND objid = $2::regnamespace::oid",
        )
        .bind(i64::from(LOCK_CLASS))
        .bind(&self.name)
        .fetch_optional(&mut raw)
        .await
        .unwrap()
    }

    /// What the holder is doing, as Postgres shows it: `idle` is outside a transaction.
    async fn holder_state(&self) -> Option<(i32, String)> {
        let pid = self.holder().await?;
        let mut raw = PgConnection::connect(&self.url).await.unwrap();
        let state = sqlx::query_scalar("SELECT state FROM pg_stat_activity WHERE pid = $1")
            .bind(pid)
            .fetch_one(&mut raw)
            .await
            .unwrap();
        Some((pid, state))
    }

    async fn cut(&self, pid: i32) {
        let mut raw = PgConnection::connect(&self.url).await.unwrap();
        let sent: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
            .bind(pid)
            .fetch_one(&mut raw)
            .await
            .unwrap();
        assert!(sent);
        while self.holder().await == Some(pid) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

fn note(id: &str) -> Note {
    Note::new(id, 1, "ann", "observation", "x")
}

fn assert_in_use(result: Result<(), Error>) {
    match result {
        Err(e @ Error::NotHeld(_)) => assert_eq!(e.to_string(), IN_USE),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn a_second_holder_is_refused_after_ten_seconds_and_cannot_write() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let first = schema.held_store().await;
    let second = schema.store().await;

    let asked = Instant::now();
    assert_in_use(second.hold().await);
    let waited = asked.elapsed();
    assert!(
        (Duration::from_secs(10)..Duration::from_secs(15)).contains(&waited),
        "{waited:?}"
    );
    assert_in_use(second.insert_note(&note("second"), 0).await);

    first.insert_note(&note("first"), 0).await.unwrap();
    assert_eq!(second.count_notes().await.unwrap(), 1);
}

#[tokio::test]
async fn an_upgrade_is_refused_after_ten_seconds_while_another_store_holds_the_database() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let holder = schema.store().await;
    holder.hold().await.unwrap();
    let other = schema.store().await;

    let asked = Instant::now();
    assert_in_use(other.migrate().await);
    let waited = asked.elapsed();
    assert!(
        (Duration::from_secs(10)..Duration::from_secs(15)).contains(&waited),
        "{waited:?}"
    );
    assert!(
        other.count_notes().await.is_err(),
        "no table may be created"
    );

    holder.migrate().await.unwrap();
    let asked = Instant::now();
    other.migrate().await.unwrap();
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "a current database needs no lock"
    );
}

#[tokio::test]
async fn a_holder_that_cannot_read_the_number_is_refused_after_ten_seconds() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    schema.store().await.migrate().await.unwrap();
    let mut raw = PgConnection::connect(&schema.url).await.unwrap();
    let mut busy = raw.begin().await.unwrap();
    let lock = format!(
        "LOCK TABLE {}.schema_version IN ACCESS EXCLUSIVE MODE",
        schema.name
    );
    sqlx::query(AssertSqlSafe(lock))
        .execute(&mut *busy)
        .await
        .unwrap();

    let s = schema.store().await;
    let asked = Instant::now();
    let refused = tokio::time::timeout(Duration::from_secs(20), s.hold())
        .await
        .expect("the read of the number has no time limit");
    let waited = asked.elapsed();
    assert!(matches!(refused, Err(Error::NotHeld(_))), "{refused:?}");
    assert!(
        (Duration::from_secs(10)..Duration::from_secs(15)).contains(&waited),
        "{waited:?}"
    );

    busy.rollback().await.unwrap();
    s.hold().await.unwrap();
}

/// The upgrade's 10 second limit on locks ends with it.
#[tokio::test]
async fn a_write_after_an_upgrade_may_wait_longer_than_ten_seconds() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.held_store().await;
    let mut raw = PgConnection::connect(&schema.url).await.unwrap();
    let mut busy = raw.begin().await.unwrap();
    let lock = format!("LOCK TABLE {}.notes IN SHARE MODE", schema.name);
    sqlx::query(AssertSqlSafe(lock))
        .execute(&mut *busy)
        .await
        .unwrap();

    let note = Note::new("n", 1, "ann", "k", "x");
    let (written, ()) = tokio::join!(s.insert_note(&note, 0), async {
        tokio::time::sleep(Duration::from_secs(11)).await;
        busy.rollback().await.unwrap();
    });
    written.unwrap();
}

/// The upgrade's 10 second limit on locks ends with it, and the 5 seconds of a claim with
/// the claim.
#[tokio::test]
async fn a_write_after_an_upgrade_and_a_claim_may_wait_longer_than_ten_seconds() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.held_store().await;
    s.insert_task("t", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("t", "ann", 0, 0, 30).await.unwrap());
    let mut raw = PgConnection::connect(&schema.url).await.unwrap();
    let mut busy = raw.begin().await.unwrap();
    let lock = format!("LOCK TABLE {}.notes IN SHARE MODE", schema.name);
    sqlx::query(AssertSqlSafe(lock))
        .execute(&mut *busy)
        .await
        .unwrap();

    let note = Note::new("n", 1, "ann", "k", "x");
    let (written, ()) = tokio::join!(s.insert_note(&note, 0), async {
        tokio::time::sleep(Duration::from_secs(11)).await;
        busy.rollback().await.unwrap();
    });
    written.unwrap();
}

#[tokio::test]
async fn a_waiting_holder_gets_the_lock_when_the_first_one_goes() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let first = schema.held_store().await;
    let second = schema.store().await;
    let (held, ()) = tokio::join!(second.hold(), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop(first);
    });
    held.unwrap();
    second.insert_note(&note("n"), 0).await.unwrap();
}

#[tokio::test]
async fn two_schemas_of_one_database_have_a_holder_each() {
    let (Some(a), Some(b)) = (Schema::new().await, Schema::new().await) else {
        return;
    };
    let (_first, _second) = (a.held_store().await, b.held_store().await);
    let (one, two) = (a.holder().await, b.holder().await);
    assert!(one.is_some() && two.is_some() && one != two);
}

#[tokio::test]
async fn holding_twice_is_harmless() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.held_store().await;
    let before = schema.holder().await;
    s.hold().await.unwrap();
    assert_eq!(schema.holder().await, before);
}

#[tokio::test]
async fn a_store_that_never_asked_takes_no_lock() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.store().await;
    s.migrate().await.unwrap();
    s.insert_note(&note("n"), 0).await.unwrap();
    assert_eq!(schema.holder().await, None);
}

#[tokio::test]
async fn the_write_after_a_cut_takes_the_lock_again() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.held_store().await;
    let before = schema.holder().await.unwrap();
    schema.cut(before).await;
    assert_eq!(schema.holder().await, None);

    s.insert_note(&note("n"), 0).await.unwrap();

    let after = schema.holder().await.expect("the lock is held again");
    assert_ne!(after, before);
}

#[tokio::test]
async fn a_write_after_a_cut_is_refused_if_another_holder_came() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let first = schema.held_store().await;
    schema.cut(schema.holder().await.unwrap()).await;
    let second = schema.held_store().await;

    assert_in_use(first.insert_note(&note("late"), 0).await);
    assert_eq!(second.count_notes().await.unwrap(), 0);
}

/// A newer server may have upgraded the database and stopped while the lock was lost.
#[tokio::test]
async fn a_write_after_a_cut_is_refused_if_the_database_is_newer() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.held_store().await;
    schema.cut(schema.holder().await.unwrap()).await;
    let mut raw = PgConnection::connect(&schema.url).await.unwrap();
    let raise = format!("UPDATE {}.schema_version SET version = 99", schema.name);
    sqlx::query(AssertSqlSafe(raise))
        .execute(&mut raw)
        .await
        .unwrap();

    for id in ["first", "second"] {
        let refused = s.insert_note(&note(id), 0).await;
        assert!(matches!(refused, Err(Error::Unsupported(_))), "{refused:?}");
    }
    let refused = s.hold().await;
    assert!(matches!(refused, Err(Error::Unsupported(_))), "{refused:?}");
    assert_eq!(s.count_notes().await.unwrap(), 0);
}

#[tokio::test]
async fn a_refused_statement_keeps_the_lock() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.held_store().await;
    let before = schema.holder().await;
    s.insert_task("t", "x", 0).await.unwrap();
    assert!(matches!(
        s.insert_task("t", "x", 0).await,
        Err(Error::Backend(_))
    ));
    s.insert_task("u", "x", 0).await.unwrap();
    assert_eq!(schema.holder().await, before);
}

/// Postgres ends a connection that stands still in the middle of a claim. That must not
/// happen after one.
#[tokio::test]
async fn a_claim_that_wins_nothing_keeps_the_lock() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.held_store().await;
    let before = schema.holder().await;
    let won = s.claim_task_leased("no such task", "ann", 0, 100, 30).await;
    assert!(!won.unwrap());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(schema.holder().await, before);
}

/// A database can have an `idle_in_transaction_session_timeout` of its own. It ends the
/// holder's connection too, if a transaction that failed stays open until the next write.
#[tokio::test]
async fn a_claim_or_takeover_that_fails_keeps_the_lock() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.held_store().await;
    let mut open = NewTask::new("open", "x", "lead");
    open.repo = Some("web".into());
    s.create_task(&open, 0).await.unwrap();
    s.set_repo_limit("web", Some(1)).await.unwrap();
    s.insert_task("late", "x", 0).await.unwrap();
    assert!(s.claim_task_leased("late", "ann", 0, 0, 30).await.unwrap());
    let idle = schema.holder().await.map(|pid| (pid, "idle".to_owned()));

    // A claim of `open` waits for the limit of its repo, and a takeover of `late` for the task.
    let mut raw = PgConnection::connect(&schema.url).await.unwrap();
    let mut hung = raw.begin().await.unwrap();
    for rows in ["repo_limits", "tasks WHERE id = 'late'"] {
        let lock = format!("SELECT 1 FROM {}.{rows} FOR UPDATE", schema.name);
        sqlx::query(AssertSqlSafe(lock))
            .execute(&mut *hung)
            .await
            .unwrap();
    }
    for (id, takeover, busy) in [
        ("a\0b", false, false),
        ("a\0b", true, false),
        ("open", false, true),
        ("late", true, true),
    ] {
        let failed = if takeover {
            s.reclaim_expired(id, "bob", 1, 100, 30).await
        } else {
            s.claim_task_leased(id, "bob", 0, 100, 30).await
        };
        match failed {
            Err(Error::Busy { attempts: 1 }) if busy => {}
            Err(Error::Backend(_)) if !busy => {}
            other => panic!("{id:?}: {other:?}"),
        }
        assert_eq!(schema.holder_state().await, idle, "{id:?}, {takeover}");
    }
    hung.rollback().await.unwrap();
    assert!(
        s.claim_task_leased("open", "bob", 0, 100, 30)
            .await
            .unwrap()
    );
}

/// As for a claim: refused halfway, with a statement that fails, and while another program
/// keeps the table of links to itself.
#[tokio::test]
async fn a_creation_with_links_that_fails_keeps_the_lock() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.held_store().await;
    s.insert_task("a", "x", 0).await.unwrap();
    let idle = schema.holder().await.map(|pid| (pid, "idle".to_owned()));
    let mut new = NewTask::new("t", "x", "lead");
    new.blocked_by = vec!["a".into(), "gone".into()];
    let refused = s.create_task(&new, 0).await;
    assert!(
        matches!(&refused, Err(Error::Refused { code, .. }) if code == "no_such_task"),
        "{refused:?}"
    );
    assert_eq!(schema.holder_state().await, idle);

    new.blocked_by.pop();
    let mut raw = PgConnection::connect(&schema.url).await.unwrap();
    let mut hung = raw.begin().await.unwrap();
    let lock = format!("LOCK TABLE {}.task_blockers IN SHARE MODE", schema.name);
    let lock = sqlx::query(AssertSqlSafe(lock));
    lock.execute(&mut *hung).await.unwrap();
    let busy = tokio::time::timeout(Duration::from_secs(60), s.create_task(&new, 0)).await;
    let busy = busy.expect("a creation waits without end");
    assert!(matches!(busy, Err(Error::Busy { attempts: 1 })), "{busy:?}");
    assert_eq!(schema.holder_state().await, idle);
    assert!(s.get_task("t").await.unwrap().is_none());
    hung.rollback().await.unwrap();

    let mut run = async |sql: &str| {
        let sql = sql.replace("task_blockers", &format!("{}.task_blockers", schema.name));
        let sql = sqlx::query(AssertSqlSafe(sql));
        sql.execute(&mut raw).await.unwrap();
    };
    run("ALTER TABLE task_blockers ADD CONSTRAINT none CHECK (blocker = '')").await;
    let failed = s.create_task(&new, 0).await;
    assert!(matches!(failed, Err(Error::Backend(_))), "{failed:?}");
    assert_eq!(schema.holder_state().await, idle);
    assert!(s.get_task("t").await.unwrap().is_none());

    run("ALTER TABLE task_blockers DROP CONSTRAINT none").await;
    assert!(s.create_task(&new, 0).await.unwrap().created);
    assert_eq!(schema.holder_state().await, idle);
}

#[tokio::test]
async fn an_upgrade_or_a_restore_that_fails_keeps_the_lock() {
    let Some(schema) = Schema::new().await else {
        return;
    };
    let s = schema.store().await;
    s.hold().await.unwrap();
    let idle = schema.holder().await.map(|pid| (pid, "idle".to_owned()));
    let mut raw = PgConnection::connect(&schema.url).await.unwrap();
    let mut run = async |sql: String| {
        let sql = sqlx::query(AssertSqlSafe(sql));
        sql.execute(&mut raw).await.unwrap();
    };

    // The upgrade adds this column.
    let name = &schema.name;
    run(format!("CREATE TABLE {name}.tasks (id TEXT, repo TEXT)")).await;
    let failed = s.migrate().await;
    assert!(matches!(failed, Err(Error::Backend(_))), "{failed:?}");
    assert_eq!(schema.holder_state().await, idle);
    run(format!("DROP TABLE {name}.tasks")).await;

    let mut board = Snapshot::default();
    board.notes.push(note("a\0b"));
    let failed = s.restore(&board, 0).await;
    assert!(matches!(failed, Err(Error::Refused { .. })), "{failed:?}");
    assert_eq!(schema.holder_state().await, idle);
    s.restore(&Snapshot::default(), 0).await.unwrap();
}

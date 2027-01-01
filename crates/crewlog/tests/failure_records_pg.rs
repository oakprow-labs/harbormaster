//! Failure records on Postgres (ADR 0190): the transaction locks the task row, after the
//! limit of its repo in a takeover, gives up after 5 seconds behind a lock, and leaves the
//! held connection idle and holding its lock when it fails. Each test asks Postgres itself
//! who waits for whom. The five seconds are the only time that is measured, and only from below.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crewlog::{Error, Failure, NewTask, Store};
use sqlx::postgres::PgConnection;
use sqlx::{AssertSqlSafe, Connection};

// This test needs only part of it.
#[allow(dead_code)]
mod place;

use place::Place;

/// Every change that writes a failure record, named as its task is.
const CHANGES: [&str; 4] = ["failed", "reclaimed", "assigned", "cancelled"];

/// "HARB" in ASCII, the advisory lock of `PgStore::hold`; every version asks for the same.
const LOCK_CLASS: i32 = 1_212_240_450;

/// The limit on a wait for a lock.
const LIMIT: Duration = Duration::from_secs(5);

/// Only for a wait that would never end.
const LONG: Duration = Duration::from_secs(60);

fn postgres_place(test: &str) -> Option<Place> {
    Place::all(test)
        .into_iter()
        .find(|place| matches!(place, Place::Postgres { .. }))
}

fn url_and_schema(place: &Place) -> (&str, &str) {
    match place {
        Place::Postgres { url, schema } => (url, schema),
        _ => unreachable!(),
    }
}

async fn claim(s: &impl Store, id: &str, owner: &str, now: i64, ttl: i64) -> i64 {
    assert!(
        s.claim_task_leased(id, owner, 0, now, ttl).await.unwrap(),
        "{id}"
    );
    s.get_task(id).await.unwrap().unwrap().version
}

async fn change(
    s: &impl Store,
    how: &str,
    id: &str,
    owner: &str,
    version: i64,
) -> Result<bool, Error> {
    match how {
        "failed" => s.finish_task(id, owner, version, 120, "failed").await,
        "reclaimed" => s.reclaim_expired(id, "new", version, 130, 30).await,
        "assigned" => s.assign_task(id, Some("pc"), version, 130).await,
        "cancelled" => s.cancel_task(id, version, 130).await,
        other => unreachable!("{other}"),
    }
}

/// Waits until `waiting` other connections wait for a lock that `held` has.
async fn wait_until_blocked(place: &Place, held: &mut PgConnection, waiting: i64) {
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(held)
        .await
        .unwrap();
    let (url, schema) = url_and_schema(place);
    let mut raw = place::pg_connection(url, schema).await;
    let blocked = async {
        loop {
            let now: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pg_stat_activity WHERE $1 = ANY (pg_blocking_pids(pid))",
            )
            .bind(pid)
            .fetch_one(&mut raw)
            .await
            .unwrap();
            if now == waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let seen = tokio::time::timeout(LONG, blocked).await;
    seen.unwrap_or_else(|_| panic!("never {waiting} at once behind the lock"));
}

async fn timed<T>(future: impl std::future::Future<Output = T>) -> (T, Duration) {
    let asked = Instant::now();
    let result = future.await;
    (result, asked.elapsed())
}

/// What Postgres shows the held connection doing, and its process.
async fn holder(place: &Place) -> Option<(i32, String)> {
    let (url, schema) = url_and_schema(place);
    let mut raw = place::pg_connection(url, schema).await;
    let pid: i32 = sqlx::query_scalar(
        "SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND granted
         AND classid = $1::int8::oid AND objid = $2::regnamespace::oid",
    )
    .bind(i64::from(LOCK_CLASS))
    .bind(schema)
    .fetch_optional(&mut raw)
    .await
    .unwrap()?;
    let state: String = sqlx::query_scalar("SELECT state FROM pg_stat_activity WHERE pid = $1")
        .bind(pid)
        .fetch_one(&mut raw)
        .await
        .unwrap();
    Some((pid, state))
}

fn for_task<'a>(failures: &'a [Failure], task: &str) -> Vec<&'a Failure> {
    failures.iter().filter(|f| f.task == task).collect()
}

fn assert_record(f: &Failure, task: &str, claim_version: i64, kind: &str, author: &str, ts: i64) {
    assert!(!f.id.is_empty() && f.id.len() <= 1024, "{f:?}");
    assert_eq!(f.task, task, "{f:?}");
    assert_eq!(f.claim_version, claim_version, "{f:?}");
    assert_eq!(f.kind, kind, "{f:?}");
    assert_eq!(f.author, author, "{f:?}");
    assert_eq!(f.ts, ts, "{f:?}");
    assert!(f.start_commit.is_empty(), "{f:?}");
    assert!(f.fingerprint.is_empty(), "{f:?}");
    assert!(!f.summary.trim().is_empty(), "{f:?}");
    assert!(f.files.is_empty(), "{f:?}");
    assert_eq!(f.parent, None, "{f:?}");
}

fn assert_change_record(failures: &[Failure], how: &str) {
    let got = for_task(failures, how);
    assert_eq!(got.len(), 1, "{how}: {failures:?}");
    let (kind, ts) = match how {
        "failed" => ("failed", 120),
        _ => ("lapsed", 130),
    };
    assert_record(got[0], how, 1, kind, "ann", ts);
}

async fn four_claimed(s: &impl Store) {
    for how in CHANGES {
        s.insert_task(how, "work", 0).await.unwrap();
        claim(s, how, "ann", 100, 30).await;
    }
}

/// A transaction holding the task row blocks a failure-record change until it ends. Another
/// task's row is not blocked: the lock is on the row, not on the table.
#[tokio::test]
async fn failure_record_changes_wait_for_the_task_row_not_the_whole_table() {
    let Some(place) = postgres_place("failure_row_lock") else {
        return;
    };
    let s = Arc::new(place.store().await);
    four_claimed(&*s).await;
    s.insert_task("other", "work", 0).await.unwrap();
    claim(&*s, "other", "ann", 100, 30).await;

    let (url, schema) = url_and_schema(&place);
    let mut raw = place::pg_connection(url, schema).await;
    let mut held = raw.begin().await.unwrap();
    let lock = format!("SELECT 1 FROM {schema}.tasks WHERE id <> 'other' FOR UPDATE");
    sqlx::query(AssertSqlSafe(lock))
        .execute(&mut *held)
        .await
        .unwrap();

    // It would be `Busy` if it asked for one of the locked rows.
    assert!(change(&*s, "failed", "other", "ann", 1).await.unwrap());

    let handles: Vec<_> = CHANGES
        .iter()
        .map(|&how| {
            let s = Arc::clone(&s);
            tokio::spawn(async move { change(&*s, how, how, "ann", 1).await })
        })
        .collect();
    wait_until_blocked(&place, &mut held, 4).await;
    for (how, handle) in CHANGES.iter().zip(&handles) {
        assert!(!handle.is_finished(), "{how} did not wait for its task row");
        let task = s.get_task(how).await.unwrap().unwrap();
        assert_eq!((task.state.as_str(), task.version), ("claimed", 1), "{how}");
    }
    let failures = s.list_failures().await.unwrap();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].task, "other");

    held.rollback().await.unwrap();
    for (how, handle) in CHANGES.iter().zip(handles) {
        assert!(handle.await.unwrap().unwrap(), "{how}");
    }
    let failures = s.list_failures().await.unwrap();
    assert_eq!(failures.len(), 5, "{failures:?}");
    let other = for_task(&failures, "other");
    assert_eq!(other.len(), 1, "{failures:?}");
    assert_record(other[0], "other", 1, "failed", "ann", 120);
    for how in CHANGES {
        assert_change_record(&failures, how);
    }
}

/// A takeover, an assignment and a cancellation lock the task before they read whose claim it
/// is. A claim that commits while they wait is the one they end, so it gets its record.
#[tokio::test]
async fn a_claim_that_commits_during_the_wait_for_its_row_is_recorded() {
    const ENDS: [&str; 3] = ["reclaimed", "assigned", "cancelled"];
    let Some(place) = postgres_place("failure_claim_in_wait") else {
        return;
    };
    let s = Arc::new(place.store().await);
    for how in ENDS {
        s.insert_task(how, "work", 0).await.unwrap();
    }

    let (url, schema) = url_and_schema(&place);
    let mut raw = place::pg_connection(url, schema).await;
    let mut claiming = raw.begin().await.unwrap();
    sqlx::query(
        "UPDATE tasks SET state = 'claimed', owner = 'ann', version = 1, lease_until = 130",
    )
    .execute(&mut *claiming)
    .await
    .unwrap();
    let handles = ENDS.map(|how| {
        let s = Arc::clone(&s);
        tokio::spawn(async move { change(&*s, how, how, "ann", 1).await })
    });
    wait_until_blocked(&place, &mut claiming, 3).await;
    claiming.commit().await.unwrap();

    for (how, handle) in ENDS.iter().zip(handles) {
        assert!(handle.await.unwrap().unwrap(), "{how}");
    }
    let failures = s.list_failures().await.unwrap();
    assert_eq!(failures.len(), 3, "{failures:?}");
    for how in ENDS {
        assert_change_record(&failures, how);
    }
}

/// A takeover locks the limit of its repo before it asks for the task row, as a claim does,
/// so the two cannot deadlock.
#[tokio::test]
async fn a_takeover_locks_its_repo_limit_before_the_task_row() {
    let Some(place) = postgres_place("failure_lock_order") else {
        return;
    };
    let s = Arc::new(place.store().await);
    let mut new = NewTask::new("late", "work", "lead");
    new.repo = Some("web".into());
    s.create_task(&new, 0).await.unwrap();
    s.set_repo_limit("web", Some(1)).await.unwrap();
    claim(&*s, "late", "ann", 100, 30).await;

    let (url, schema) = url_and_schema(&place);
    let mut raw = place::pg_connection(url, schema).await;
    let mut held = raw.begin().await.unwrap();
    let lock = format!("SELECT 1 FROM {schema}.tasks WHERE id = 'late' FOR UPDATE");
    sqlx::query(AssertSqlSafe(lock))
        .execute(&mut *held)
        .await
        .unwrap();

    let takeover = {
        let s = Arc::clone(&s);
        tokio::spawn(async move { s.reclaim_expired("late", "new", 1, 130, 30).await })
    };
    wait_until_blocked(&place, &mut held, 1).await;
    let mut probe = place::pg_connection(url, schema).await;
    let limit = format!("SELECT 1 FROM {schema}.repo_limits WHERE repo = 'web' FOR UPDATE NOWAIT");
    match sqlx::query(AssertSqlSafe(limit)).execute(&mut probe).await {
        Err(e) => assert_eq!(
            e.as_database_error().and_then(|e| e.code()).as_deref(),
            Some("55P03"),
            "{e}"
        ),
        Ok(_) => panic!("the takeover waited for the task row before locking its repo limit"),
    }

    held.rollback().await.unwrap();
    assert!(takeover.await.unwrap().unwrap());
    let failures = s.list_failures().await.unwrap();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_record(&failures[0], "late", 1, "lapsed", "ann", 130);
}

/// A failed finish, takeover, assignment and cancellation each give up after 5 seconds
/// behind a held task row, writing nothing, and work again once the row is free.
#[tokio::test]
async fn failure_record_changes_give_up_after_five_seconds_behind_a_row_lock() {
    let Some(place) = postgres_place("failure_five_seconds") else {
        return;
    };
    let s = place.store().await;
    four_claimed(&s).await;
    // Each record notes the limits of the transaction that writes it.
    place
        .sql(&[
            "CREATE TABLE limits (lock_wait TEXT, idle TEXT)".into(),
            "CREATE FUNCTION note_limits() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
               INSERT INTO limits VALUES (current_setting('lock_timeout'),
                 current_setting('idle_in_transaction_session_timeout'));
               RETURN NEW; END $$"
                .into(),
            "CREATE TRIGGER note_limits BEFORE INSERT ON failures
             FOR EACH ROW EXECUTE FUNCTION note_limits()"
                .into(),
        ])
        .await;

    let (url, schema) = url_and_schema(&place);
    let mut raw = place::pg_connection(url, schema).await;
    let mut held = raw.begin().await.unwrap();
    let lock = format!("SELECT 1 FROM {schema}.tasks FOR UPDATE");
    sqlx::query(AssertSqlSafe(lock))
        .execute(&mut *held)
        .await
        .unwrap();

    let (failed, reclaimed, assigned, cancelled) = tokio::time::timeout(LONG, async {
        tokio::join!(
            timed(change(&s, "failed", "failed", "ann", 1)),
            timed(change(&s, "reclaimed", "reclaimed", "ann", 1)),
            timed(change(&s, "assigned", "assigned", "ann", 1)),
            timed(change(&s, "cancelled", "cancelled", "ann", 1)),
        )
    })
    .await
    .expect("a failure record change waits without end");
    for (how, (result, elapsed)) in [
        ("failed", failed),
        ("reclaimed", reclaimed),
        ("assigned", assigned),
        ("cancelled", cancelled),
    ] {
        assert!(
            matches!(result, Err(Error::Busy { attempts: 1 })),
            "{how}: {result:?}"
        );
        assert!(elapsed >= LIMIT, "{how}: {elapsed:?}");
        let task = s.get_task(how).await.unwrap().unwrap();
        assert_eq!(
            (task.state.as_str(), task.owner.as_deref(), task.version),
            ("claimed", Some("ann"), 1),
            "{how}"
        );
    }
    assert!(s.list_failures().await.unwrap().is_empty());

    held.rollback().await.unwrap();
    for how in CHANGES {
        assert!(change(&s, how, how, "ann", 1).await.unwrap(), "{how}");
    }
    let failures = s.list_failures().await.unwrap();
    assert_eq!(failures.len(), 4, "{failures:?}");
    for how in CHANGES {
        assert_change_record(&failures, how);
    }
    let limits: Vec<(String, String)> = sqlx::query_as("SELECT lock_wait, idle FROM limits")
        .fetch_all(&mut raw)
        .await
        .unwrap();
    assert_eq!(limits, vec![("5s".to_owned(), "3s".to_owned()); 4]);
}

/// A record that cannot be written rolls the task change back and leaves the held
/// connection idle, with the same process still holding the database.
#[tokio::test]
async fn failure_record_changes_that_fail_keep_the_held_connection_and_its_lock() {
    let Some(place) = postgres_place("failure_held_error") else {
        return;
    };
    let s = place.store().await;
    s.hold().await.unwrap();
    four_claimed(&s).await;
    let idle = holder(&place).await.expect("the lock is held");
    assert_eq!(idle.1, "idle");

    let (url, schema) = url_and_schema(&place);
    let mut raw = place::pg_connection(url, schema).await;
    let rename = format!("ALTER TABLE {schema}.failures RENAME TO gone");
    sqlx::query(AssertSqlSafe(rename))
        .execute(&mut raw)
        .await
        .unwrap();
    for how in CHANGES {
        let before = s.get_task(how).await.unwrap().unwrap();
        let changed = change(&s, how, how, "ann", 1).await;
        assert!(
            matches!(changed, Err(Error::Backend(_))),
            "{how}: {changed:?}"
        );
        assert_eq!(s.get_task(how).await.unwrap().unwrap(), before, "{how}");
        assert_eq!(holder(&place).await, Some(idle.clone()), "{how}");
    }
    let restore = format!("ALTER TABLE {schema}.gone RENAME TO failures");
    sqlx::query(AssertSqlSafe(restore))
        .execute(&mut raw)
        .await
        .unwrap();
    assert!(s.list_failures().await.unwrap().is_empty());

    // Each record notes the process that writes it.
    place
        .sql(&[
            "CREATE TABLE writers (pid INT)".into(),
            "CREATE FUNCTION note_writer() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
               INSERT INTO writers VALUES (pg_backend_pid()); RETURN NEW; END $$"
                .into(),
            "CREATE TRIGGER note_writer BEFORE INSERT ON failures
             FOR EACH ROW EXECUTE FUNCTION note_writer()"
                .into(),
        ])
        .await;
    for how in CHANGES {
        assert!(change(&s, how, how, "ann", 1).await.unwrap(), "{how}");
    }
    let writers: Vec<i32> = sqlx::query_scalar("SELECT pid FROM writers")
        .fetch_all(&mut raw)
        .await
        .unwrap();
    assert_eq!(writers, [idle.0; 4], "not over the held connection");
    let failures = s.list_failures().await.unwrap();
    assert_eq!(failures.len(), 4, "{failures:?}");
    for how in CHANGES {
        assert_change_record(&failures, how);
    }
    assert_eq!(holder(&place).await, Some(idle));
}

/// A change that times out behind a row lock also leaves the held connection idle and the
/// same process holding the database.
#[tokio::test]
async fn a_failure_record_change_that_times_out_keeps_the_held_connection() {
    let Some(place) = postgres_place("failure_held_timeout") else {
        return;
    };
    let s = place.store().await;
    s.hold().await.unwrap();
    s.insert_task("t", "work", 0).await.unwrap();
    claim(&s, "t", "ann", 100, 30).await;
    let idle = holder(&place).await.expect("the lock is held");
    assert_eq!(idle.1, "idle");

    let (url, schema) = url_and_schema(&place);
    let mut raw = place::pg_connection(url, schema).await;
    let mut held = raw.begin().await.unwrap();
    let lock = format!("SELECT 1 FROM {schema}.tasks WHERE id = 't' FOR UPDATE");
    sqlx::query(AssertSqlSafe(lock))
        .execute(&mut *held)
        .await
        .unwrap();

    let (result, elapsed) = tokio::time::timeout(LONG, timed(change(&s, "failed", "t", "ann", 1)))
        .await
        .expect("a failed finish waits without end");
    assert!(
        matches!(result, Err(Error::Busy { attempts: 1 })),
        "{result:?}"
    );
    assert!(elapsed >= LIMIT, "{elapsed:?}");
    let task = s.get_task("t").await.unwrap().unwrap();
    assert_eq!(
        (task.state.as_str(), task.owner.as_deref(), task.version),
        ("claimed", Some("ann"), 1)
    );
    assert!(s.list_failures().await.unwrap().is_empty());
    assert_eq!(holder(&place).await, Some(idle.clone()));

    held.rollback().await.unwrap();
    assert!(change(&s, "failed", "t", "ann", 1).await.unwrap());
    let failures = s.list_failures().await.unwrap();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_record(&failures[0], "t", 1, "failed", "ann", 120);
    assert_eq!(holder(&place).await, Some(idle));
}

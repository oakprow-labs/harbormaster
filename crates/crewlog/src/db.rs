use std::sync::Arc;
use std::time::Duration;

use crate::{
    CheckpointTask, Created, Error, NewTask, Note, NoteFilter, NoteSummary, PgStore, Repo,
    Snapshot, Store, Task, TursoStore,
};

const SCHEMES: &str = "turso://, sqlite://, postgres:// or postgresql://";

/// A store opened from a URL; see [`connect`].
pub enum Db {
    Turso(TursoStore),
    Postgres(PgStore),
}

/// Opens the backend a URL names: `turso://path` or `sqlite://path` for Turso.
/// `postgres://...` opens Postgres. `turso://path?mvcc` creates or opens a database in MVCC mode.
pub async fn connect(url: &str) -> Result<Db, Error> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| {
        Error::Config(format!(
            "the database URL has no scheme; it starts with {SCHEMES}"
        ))
    })?;
    if cfg!(windows) && matches!(scheme, "turso" | "sqlite") {
        check_drive_letter(scheme, rest)?;
    }
    match scheme {
        "turso" | "sqlite" => {
            let (path, opened) = match rest.rsplit_once('?') {
                Some((path, "mvcc")) => (path, TursoStore::open_mvcc(path).await),
                Some((_, query)) => return Err(bad_option(query)),
                None => (rest, TursoStore::open(rest).await),
            };
            opened
                .map(Db::Turso)
                .map_err(|e| match may_hold_password(path) {
                    true => without_path(e),
                    false => e,
                })
        }
        "postgres" | "postgresql" => Ok(Db::Postgres(PgStore::open(url).await?)),
        _ => Err(Error::Config(format!(
            "the database URL has an unknown scheme; it starts with {SCHEMES}"
        ))),
    }
}

/// An unknown option is not shown: it may be a password.
fn bad_option(query: &str) -> Error {
    Error::Config(match query.split_once('=') {
        Some(("mvcc", _)) => "the URL option mvcc takes no value".into(),
        _ => "unknown URL option; the only one is ?mvcc".into(),
    })
}

/// Whether `text` may have a password in it, so that no message may show it.
pub(crate) fn may_hold_password(text: &str) -> bool {
    // No drive letter is left out: `u:/...` can be a user name and a password.
    let text = text.to_ascii_lowercase();
    let schemes = ["postgres:", "postgresql:", "turso:", "sqlite:"];
    ["://", "?", "password=", "%40"]
        .iter()
        .chain(&schemes)
        .any(|mark| text.contains(mark))
        || text
            .split_once(':')
            .is_some_and(|(_, rest)| rest.contains('@'))
}

/// The error without its text, which names the path and may repeat it in the reason.
fn without_path(e: Error) -> Error {
    let why = "cannot open the database: its path looks like a database URL with a password, \
               so neither the path nor the reason is shown"
        .to_owned();
    match e {
        Error::Backend(_) => Error::Backend(why),
        Error::Config(_) => Error::Config(why),
        other => other,
    }
}

/// `turso:///C:/...` is not a file on Windows: the path would start with a slash.
fn check_drive_letter(scheme: &str, rest: &str) -> Result<(), Error> {
    match rest.strip_prefix('/') {
        Some(path) if matches!(path.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic()) =>
        {
            let right = "a Windows path goes straight after the two slashes";
            let plain = path.strip_suffix("?mvcc").unwrap_or(path);
            Err(Error::Config(match may_hold_password(plain) {
                true => format!("{right}, with no slash before the drive letter"),
                false => format!("{right}: {scheme}://{path}"),
            }))
        }
        _ => Ok(()),
    }
}

impl Db {
    /// Keeps every other holder off this database for as long as this `Db` lives.
    /// Call it once, before [`migrate`](Store::migrate) and any write.
    ///
    /// On Postgres it asks for up to 10 seconds, then gives [`Error::NotHeld`]. If the
    /// connection that holds the database is lost, the next write takes the lock again
    /// first, or fails with the same error and writes nothing. A database with a schema
    /// number from a newer version is not held: this call, and a write that takes the
    /// lock again, give [`Error::Unsupported`] and write nothing (ADR 0059). Only stores
    /// that call `hold` keep each other out. On Turso it does nothing.
    pub async fn hold(&self) -> Result<(), Error> {
        match self {
            Db::Turso(_) => Ok(()),
            Db::Postgres(s) => s.hold().await,
        }
    }

    /// The number of tasks and of notes, each counted no further than `at_most`, so that
    /// it takes a bounded time on a large board. `None` if there is no board yet, as
    /// before the first [`migrate`](Store::migrate) of a new database.
    pub async fn count_board(&self, at_most: i64) -> Result<Option<(i64, i64)>, Error> {
        match self {
            Db::Turso(s) => s.count_board(at_most).await,
            Db::Postgres(s) => s.count_board(at_most).await,
        }
    }

    /// Checkpoints a Turso database every `interval` until the returned handle
    /// is dropped or the database is. On Postgres the schedule does nothing.
    /// Holds only a weak reference, so it never keeps the database alive.
    /// Failures are dropped; use
    /// [`checkpoint_every_with`](Self::checkpoint_every_with) to see them.
    pub fn checkpoint_every(db: &Arc<Self>, interval: Duration) -> CheckpointTask {
        Self::checkpoint_every_with(db, interval, |_| {})
    }

    /// Like [`checkpoint_every`](Self::checkpoint_every), passing each failed
    /// checkpoint to `on_error`. The schedule carries on afterwards.
    /// `on_error` runs on the background task: it must not block, and a panic
    /// in it ends the schedule.
    pub fn checkpoint_every_with(
        db: &Arc<Self>,
        interval: Duration,
        mut on_error: impl FnMut(Error) + Send + 'static,
    ) -> CheckpointTask {
        let weak = Arc::downgrade(db);
        CheckpointTask::new(tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(db) = weak.upgrade() else { return };
                if let Db::Turso(store) = &*db
                    && let Err(e) = store.checkpoint().await
                {
                    on_error(e);
                }
            }
        }))
    }
}

impl Store for Db {
    async fn migrate(&self) -> Result<(), Error> {
        match self {
            Db::Turso(s) => s.migrate().await,
            Db::Postgres(s) => s.migrate().await,
        }
    }
    async fn insert_note(&self, note: &Note, now: i64) -> Result<(), Error> {
        match self {
            Db::Turso(s) => s.insert_note(note, now).await,
            Db::Postgres(s) => s.insert_note(note, now).await,
        }
    }
    async fn get_note(&self, id: &str) -> Result<Option<Note>, Error> {
        match self {
            Db::Turso(s) => s.get_note(id).await,
            Db::Postgres(s) => s.get_note(id).await,
        }
    }
    async fn count_notes(&self) -> Result<i64, Error> {
        match self {
            Db::Turso(s) => s.count_notes().await,
            Db::Postgres(s) => s.count_notes().await,
        }
    }
    async fn search_notes(&self, keyword: &str) -> Result<Vec<Note>, Error> {
        match self {
            Db::Turso(s) => s.search_notes(keyword).await,
            Db::Postgres(s) => s.search_notes(keyword).await,
        }
    }
    async fn search_notes_pattern(&self, pattern: &str) -> Result<Vec<Note>, Error> {
        match self {
            Db::Turso(s) => s.search_notes_pattern(pattern).await,
            Db::Postgres(s) => s.search_notes_pattern(pattern).await,
        }
    }
    async fn insert_task(&self, id: &str, title: &str, now: i64) -> Result<(), Error> {
        match self {
            Db::Turso(s) => s.insert_task(id, title, now).await,
            Db::Postgres(s) => s.insert_task(id, title, now).await,
        }
    }
    async fn create_task(&self, task: &NewTask, now: i64) -> Result<Created, Error> {
        match self {
            Db::Turso(s) => s.create_task(task, now).await,
            Db::Postgres(s) => s.create_task(task, now).await,
        }
    }
    async fn get_task(&self, id: &str) -> Result<Option<Task>, Error> {
        match self {
            Db::Turso(s) => s.get_task(id).await,
            Db::Postgres(s) => s.get_task(id).await,
        }
    }
    async fn claim_task_leased(
        &self,
        id: &str,
        owner: &str,
        expected_version: i64,
        now: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => {
                s.claim_task_leased(id, owner, expected_version, now, ttl)
                    .await
            }
            Db::Postgres(s) => {
                s.claim_task_leased(id, owner, expected_version, now, ttl)
                    .await
            }
        }
    }
    async fn renew_lease(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => s.renew_lease(id, owner, version, now, ttl).await,
            Db::Postgres(s) => s.renew_lease(id, owner, version, now, ttl).await,
        }
    }
    async fn reclaim_expired(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        ttl: i64,
    ) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => s.reclaim_expired(id, owner, version, now, ttl).await,
            Db::Postgres(s) => s.reclaim_expired(id, owner, version, now, ttl).await,
        }
    }

    async fn remove_blocker(&self, id: &str, blocker: &str) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => s.remove_blocker(id, blocker).await,
            Db::Postgres(s) => s.remove_blocker(id, blocker).await,
        }
    }

    async fn list_tasks(&self, state: Option<&str>) -> Result<Vec<Task>, Error> {
        match self {
            Db::Turso(s) => s.list_tasks(state).await,
            Db::Postgres(s) => s.list_tasks(state).await,
        }
    }
    async fn snapshot(&self) -> Result<Snapshot, Error> {
        match self {
            Db::Turso(s) => s.snapshot().await,
            Db::Postgres(s) => s.snapshot().await,
        }
    }
    async fn restore(&self, board: &Snapshot, now: i64) -> Result<(), Error> {
        match self {
            Db::Turso(s) => s.restore(board, now).await,
            Db::Postgres(s) => s.restore(board, now).await,
        }
    }
    async fn finish_task(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
        outcome: &str,
    ) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => s.finish_task(id, owner, version, now, outcome).await,
            Db::Postgres(s) => s.finish_task(id, owner, version, now, outcome).await,
        }
    }
    async fn release_task(
        &self,
        id: &str,
        owner: &str,
        version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => s.release_task(id, owner, version, now).await,
            Db::Postgres(s) => s.release_task(id, owner, version, now).await,
        }
    }
    async fn assign_task(
        &self,
        id: &str,
        assignee: Option<&str>,
        expected_version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => s.assign_task(id, assignee, expected_version, now).await,
            Db::Postgres(s) => s.assign_task(id, assignee, expected_version, now).await,
        }
    }

    async fn cancel_task(&self, id: &str, expected_version: i64, now: i64) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => s.cancel_task(id, expected_version, now).await,
            Db::Postgres(s) => s.cancel_task(id, expected_version, now).await,
        }
    }

    async fn reopen_task(&self, id: &str, expected_version: i64, now: i64) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => s.reopen_task(id, expected_version, now).await,
            Db::Postgres(s) => s.reopen_task(id, expected_version, now).await,
        }
    }

    async fn set_repo_limit(&self, repo: &str, limit: Option<i64>) -> Result<(), Error> {
        match self {
            Db::Turso(s) => s.set_repo_limit(repo, limit).await,
            Db::Postgres(s) => s.set_repo_limit(repo, limit).await,
        }
    }
    async fn list_repos(&self, now: i64) -> Result<Vec<Repo>, Error> {
        match self {
            Db::Turso(s) => s.list_repos(now).await,
            Db::Postgres(s) => s.list_repos(now).await,
        }
    }
    async fn insert_note_fenced(
        &self,
        note: &Note,
        task_id: &str,
        owner: &str,
        version: i64,
        now: i64,
    ) -> Result<bool, Error> {
        match self {
            Db::Turso(s) => {
                s.insert_note_fenced(note, task_id, owner, version, now)
                    .await
            }
            Db::Postgres(s) => {
                s.insert_note_fenced(note, task_id, owner, version, now)
                    .await
            }
        }
    }
    async fn insert_note_on_task(&self, note: &Note, task_id: &str, now: i64) -> Result<(), Error> {
        match self {
            Db::Turso(s) => s.insert_note_on_task(note, task_id, now).await,
            Db::Postgres(s) => s.insert_note_on_task(note, task_id, now).await,
        }
    }
    async fn list_notes(&self, task_id: &str) -> Result<Vec<Note>, Error> {
        match self {
            Db::Turso(s) => s.list_notes(task_id).await,
            Db::Postgres(s) => s.list_notes(task_id).await,
        }
    }
    async fn list_recent_notes(&self, filter: &NoteFilter) -> Result<Vec<NoteSummary>, Error> {
        match self {
            Db::Turso(s) => s.list_recent_notes(filter).await,
            Db::Postgres(s) => s.list_recent_notes(filter).await,
        }
    }
    async fn list_last_notes(&self) -> Result<Vec<NoteSummary>, Error> {
        match self {
            Db::Turso(s) => s.list_last_notes().await,
            Db::Postgres(s) => s.list_last_notes().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only Windows runs this check in `connect`, so it is tested here on every system.
    #[test]
    fn a_slash_before_a_drive_letter_is_refused_with_the_right_form() {
        for (rest, right) in [
            ("/C:/Users/a/crew.db", "turso://C:/Users/a/crew.db"),
            (r"/c:\crew.db", r"turso://c:\crew.db"),
            ("/D:/crew.db?mvcc", "turso://D:/crew.db?mvcc"),
        ] {
            let Err(Error::Config(said)) = check_drive_letter("turso", rest) else {
                panic!("{rest} was accepted");
            };
            assert!(said.ends_with(right), "{said}");
        }
    }

    #[test]
    fn a_drive_letter_message_shows_no_password() {
        for rest in [
            "/a:MADEUP@host/db",
            "/C:/x?u:MADEUP",
            "/C:/x?password=MADEUP?mvcc",
            "/C://u:MADEUP@host/db",
        ] {
            let Err(Error::Config(said)) = check_drive_letter("turso", rest) else {
                panic!("{rest} was accepted");
            };
            assert!(!said.contains("MADEUP"), "{said}");
            assert!(said.contains("straight after the two slashes"), "{said}");
        }
    }

    #[test]
    fn other_paths_pass_the_drive_letter_check() {
        for rest in [
            "C:/crew.db",
            r"C:\crew.db",
            "./crew.db",
            ":memory:",
            "/var/lib/crew.db",
            "/C/crew.db",
            "/1:/crew.db",
            "/\u{e9}:/crew.db",
            "/",
            "",
        ] {
            assert!(check_drive_letter("turso", rest).is_ok(), "{rest}");
        }
    }
}

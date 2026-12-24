//! Creates, claims, renewals, reclaims, releases, reassignments and notes that hit one task at
//! the same moment over separate connections: several stores on one Turso file (plain WAL and
//! MVCC), or the connection pool of one Postgres store.

use std::sync::Arc;

use crewlog::{Error, NewTask, Note, PgStore, Store, Task, TursoStore};
use tokio::sync::Barrier;

const OWNERS: [&str; 6] = ["w0", "w1", "w2", "w3", "w4", "w5"];
const ROUNDS: usize = 25;

/// Owner or assignee and version, then `now` and `ttl` where the call takes them.
#[derive(Clone, Copy)]
enum Op {
    ClaimLeased(&'static str, i64, i64, i64),
    Renew(&'static str, i64, i64, i64),
    Reclaim(&'static str, i64, i64, i64),
    Release(&'static str, i64, i64),
    Assign(Option<&'static str>, i64, i64),
}

/// Asks again while the database is busy: a busy error writes nothing. A task that is for
/// someone else counts as lost.
async fn run<S: Store>(s: &S, id: &str, op: Op) -> bool {
    loop {
        let done = match op {
            Op::ClaimLeased(who, v, now, ttl) => s.claim_task_leased(id, who, v, now, ttl).await,
            Op::Renew(who, v, now, ttl) => s.renew_lease(id, who, v, now, ttl).await,
            Op::Reclaim(who, v, now, ttl) => s.reclaim_expired(id, who, v, now, ttl).await,
            Op::Release(who, v, now) => s.release_task(id, who, v, now).await,
            Op::Assign(to, v, now) => s.assign_task(id, to, v, now).await,
        };
        match done {
            Err(Error::Busy { .. }) => {}
            Err(Error::Refused { code, .. }) if code == "not_for_you" => return false,
            done => return done.unwrap(),
        }
    }
}

/// Runs each op on its own store, all released at the same moment.
async fn race<S: Store + Send + Sync + 'static>(
    stores: &[Arc<S>],
    id: &str,
    ops: [Op; OWNERS.len()],
) -> Vec<bool> {
    let start = Arc::new(Barrier::new(ops.len()));
    let running: Vec<_> = ops
        .into_iter()
        .zip(stores)
        .map(|(op, s)| {
            let (start, s, id) = (Arc::clone(&start), Arc::clone(s), id.to_owned());
            tokio::spawn(async move {
                start.wait().await;
                run(&*s, &id, op).await
            })
        })
        .collect();
    let mut won = Vec::new();
    for r in running {
        won.push(r.await.unwrap());
    }
    won
}

fn wins(won: &[bool]) -> usize {
    won.iter().filter(|w| **w).count()
}

async fn the_task<S: Store>(stores: &[Arc<S>], id: &str) -> Task {
    stores[0].get_task(id).await.unwrap().unwrap()
}

/// Every owner claims at `version`.
fn claims(version: i64) -> [Op; OWNERS.len()] {
    OWNERS.map(|who| Op::ClaimLeased(who, version, 100, 30))
}

/// First for the open task, then for the held one at its current version.
async fn many_claimers<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        stores[0].insert_task(&id, "contested", 0).await.unwrap();
        let won = race(stores, &id, claims(0)).await;
        assert_eq!(wins(&won), 1, "{id}: {won:?}");
        let t = the_task(stores, &id).await;
        let winner = OWNERS[won.iter().position(|w| *w).unwrap()];
        assert_eq!((t.owner.as_deref(), t.version), (Some(winner), 1));

        assert_eq!(
            wins(&race(stores, &id, claims(1)).await),
            0,
            "{id} was held"
        );
        assert_eq!(the_task(stores, &id).await, t);
    }
}

async fn insert_for<S: Store>(s: &S, id: &str, assignee: &str) {
    let mut new = NewTask::new(id, "contested", "ann");
    new.assignee = Some(assignee.into());
    assert_eq!(create(s, &new).await, Some(true));
}

/// Six ask for the open task, and then for its claim that has ended. The task is for one of
/// them, who gets it however late it is.
async fn one_addressee_among_others<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    const OTHERS: [&str; OWNERS.len()] = ["box/w3", "pc2", "PC/ann", "p", "pc2/ann", "box/pc"];
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        insert_for(&*stores[0], &id, "pc").await;
        for (version, who) in [(0, "pc/ann"), (1, "pc/bob")] {
            let mut ops = OTHERS.map(|other| match version {
                0 => Op::ClaimLeased(other, 0, 100, 30),
                _ => Op::Reclaim(other, 1, 130, 30),
            });
            let theirs = round % ops.len();
            ops[theirs] = match version {
                0 => Op::ClaimLeased(who, 0, 100, 30),
                _ => Op::Reclaim(who, 1, 130, 30),
            };
            let won = race(stores, &id, ops).await;
            assert!(won[theirs] && wins(&won) == 1, "{id}: {won:?}");
            let t = the_task(stores, &id).await;
            assert_eq!((t.owner.as_deref(), t.version), (Some(who), version + 1));
        }
    }
}

/// Two assign the open task while four claim it. Only one of the first four can win: the
/// version rises either way, so a claim at the old one never gets the task under its new
/// name.
async fn reassignments_against_claims<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        insert_for(&*stores[0], &id, "pc").await;
        let ops = [
            Op::Assign(Some("box"), 0, 100),
            Op::Assign(None, 0, 100),
            Op::ClaimLeased("pc/ann", 0, 100, 30),
            Op::ClaimLeased("pc/bob", 0, 100, 30),
            Op::ClaimLeased("box/w3", 0, 100, 30),
            Op::ClaimLeased("lab/x", 0, 100, 30),
        ];
        let won = race(stores, &id, ops).await;
        assert_eq!(wins(&won), 1, "{id}: {won:?}");
        let expected = match won.iter().position(|w| *w).unwrap() {
            0 => ("open", None, Some("box")),
            1 => ("open", None, None),
            2 => ("claimed", Some("pc/ann"), Some("pc")),
            3 => ("claimed", Some("pc/bob"), Some("pc")),
            _ => panic!("{id} went to someone it is not for: {won:?}"),
        };
        let t = the_task(stores, &id).await;
        let state = (t.state.as_str(), t.owner.as_deref(), t.assignee.as_deref());
        assert_eq!((state, t.version), (expected, 1), "{id}: {won:?}");
    }
}

/// The holder renews in the last second it may, while two take over and two assign the
/// task in the second the lease ends.
async fn reassignments_against_a_renewal_and_takeovers<S: Store + Send + Sync + 'static>(
    stores: &[Arc<S>],
) {
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        insert_for(&*stores[0], &id, "pc").await;
        assert!(run(&*stores[0], &id, Op::ClaimLeased("pc/ann", 0, 100, 30)).await);
        let ops = [
            Op::Assign(Some("box"), 1, 130),
            Op::Assign(None, 1, 130),
            Op::Renew("pc/ann", 1, 129, 500),
            Op::Reclaim("pc/bob", 1, 130, 30),
            Op::Reclaim("box/w3", 1, 130, 30),
            Op::Reclaim("lab/x", 1, 130, 30),
        ];
        let won = race(stores, &id, ops).await;
        assert_eq!(wins(&won), 1, "{id}: {won:?}");
        let expected = match won.iter().position(|w| *w).unwrap() {
            0 => (None, Some("box"), 2, None),
            1 => (None, None, 2, None),
            2 => (Some("pc/ann"), Some("pc"), 1, Some(629)),
            3 => (Some("pc/bob"), Some("pc"), 2, Some(160)),
            _ => panic!("{id} went to someone it is not for: {won:?}"),
        };
        let t = the_task(stores, &id).await;
        let state = if t.owner.is_some() { "claimed" } else { "open" };
        assert_eq!(t.state, state, "{id}: {won:?}");
        let stored = (
            t.owner.as_deref(),
            t.assignee.as_deref(),
            t.version,
            t.lease_until,
        );
        assert_eq!(stored, expected, "{id}: {won:?}");
    }
}

/// One name throughout: the old holder renews in the last second it may, or in
/// the second the lease ends, while five new sessions try to take over.
async fn a_renewal_against_takeovers<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        let renew_at = if round % 5 == 0 { 130 } else { 129 };
        stores[0].insert_task(&id, "contested", 0).await.unwrap();
        assert!(run(&*stores[0], &id, Op::ClaimLeased("ann", 0, 100, 30)).await);
        let mut ops = [Op::Reclaim("ann", 1, 130, 30); OWNERS.len()];
        ops[round % OWNERS.len()] = Op::Renew("ann", 1, renew_at, 500);
        let won = race(stores, &id, ops).await;
        assert_eq!(wins(&won), 1, "{id}: {won:?}");
        let renewed = won[round % OWNERS.len()];
        assert!(!(renewed && renew_at == 130), "{id} renewed too late");
        let t = the_task(stores, &id).await;
        let expected = if renewed {
            (1, Some(629))
        } else {
            (2, Some(160))
        };
        assert_eq!((t.version, t.lease_until), expected, "{id}: {won:?}");
    }
}

/// One name again: whatever the order, the old holder's renewals end up neither
/// on the released task nor on the next session's claim.
async fn a_release_against_renewals<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        stores[0].insert_task(&id, "contested", 0).await.unwrap();
        assert!(run(&*stores[0], &id, Op::ClaimLeased("ann", 0, 100, 30)).await);
        let mut ops = [Op::Renew("ann", 1, 110, 500); OWNERS.len()];
        ops[1] = Op::Release("ann", 1, 110);
        ops[3] = Op::ClaimLeased("ann", 2, 110, 30);
        let won = race(stores, &id, ops).await;
        assert!(won[1], "{id}: the holder can always release");
        let t = the_task(stores, &id).await;
        let expected = if won[3] {
            ("claimed", Some("ann"), 3, Some(140))
        } else {
            ("open", None, 2, None)
        };
        assert_eq!(
            (
                t.state.as_str(),
                t.owner.as_deref(),
                t.version,
                t.lease_until
            ),
            expected,
            "{id}: {won:?}"
        );
    }
}

/// Whether this call made the task, or `None` if a different one has the id.
async fn create<S: Store>(s: &S, new: &NewTask) -> Option<bool> {
    loop {
        match s.create_task(new, 0).await {
            Ok(answer) => return Some(answer.created),
            Err(Error::Refused { code, .. }) if code == "already_exists" => return None,
            Err(Error::Busy { .. }) => {}
            Err(e) => panic!("{e}"),
        }
    }
}

/// Three callers send one brief and three another. One call makes the task, the two
/// others with its brief are told that it was there, and the rest are refused.
async fn many_creators<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    const BRIEFS: [&str; 2] = ["first", "second"];
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        let start = Arc::new(Barrier::new(stores.len()));
        let running: Vec<_> = (0..stores.len())
            .map(|i| {
                let (start, s) = (Arc::clone(&start), Arc::clone(&stores[i]));
                let mut new = NewTask::new(&id, "contested", "ann");
                new.brief = Some(BRIEFS[i % 2].into());
                tokio::spawn(async move {
                    start.wait().await;
                    create(&*s, &new).await
                })
            })
            .collect();
        let mut got = [Vec::new(), Vec::new()];
        for (i, r) in running.into_iter().enumerate() {
            got[i % 2].push(r.await.unwrap());
        }
        let brief = the_task(stores, &id).await.brief.unwrap();
        let kept = BRIEFS.iter().position(|b| *b == brief).unwrap();
        got[kept].sort_unstable();
        assert_eq!(got[kept], [Some(false), Some(false), Some(true)], "{id}");
        assert_eq!(got[1 - kept], [None; 3], "{id}");
    }
    assert_eq!(stores[0].list_tasks(None).await.unwrap().len(), ROUNDS);
}

/// Whether this call was told that the note is there.
async fn put_on_task<S: Store>(s: &S, note: &Note, task: &str) -> bool {
    loop {
        match s.insert_note_on_task(note, task, 100).await {
            Ok(()) => return true,
            Err(Error::Refused { code, .. }) if code == "no_such_task" => return false,
            Err(Error::Busy { .. }) => {}
            Err(e) => panic!("{e}"),
        }
    }
}

/// One caller makes the task while five put three notes on it, two of them twice. A
/// note is there if a caller was told so, and only then.
async fn notes_against_the_creation_of_their_task<S: Store + Send + Sync + 'static>(
    stores: &[Arc<S>],
) {
    for round in 0..ROUNDS {
        let task = format!("t{round}");
        let start = Arc::new(Barrier::new(stores.len()));
        let running: Vec<_> = (0..stores.len())
            .map(|i| {
                let (start, s, task) = (Arc::clone(&start), Arc::clone(&stores[i]), task.clone());
                let note = Note::new(format!("{task}-{}", i % 3), 1, "ann", "k", "x");
                tokio::spawn(async move {
                    start.wait().await;
                    if i == 0 {
                        assert_eq!(
                            create(&*s, &NewTask::new(task, "x", "ann")).await,
                            Some(true)
                        );
                        return None;
                    }
                    put_on_task(&*s, &note, &task).await.then_some(note.id)
                })
            })
            .collect();
        let mut told = Vec::new();
        for r in running {
            told.extend(r.await.unwrap());
        }
        told.sort_unstable();
        told.dedup();
        let listed = stores[0].list_notes(&task).await.unwrap();
        let ids: Vec<_> = listed.into_iter().map(|n| n.id).collect();
        assert_eq!(ids, told);
        for i in 0..3 {
            let id = format!("{task}-{i}");
            let there = stores[0].get_note(&id).await.unwrap().is_some();
            assert_eq!(there, told.contains(&id), "{id}");
        }
    }
}

struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("crewlog-race-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn db(&self) -> String {
        self.0.join("crew.db").display().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn turso(tag: &str, mvcc: bool) -> (Scratch, Vec<Arc<TursoStore>>) {
    let file = Scratch::new(tag);
    let mut stores = Vec::new();
    for _ in OWNERS {
        let s = if mvcc {
            TursoStore::open_mvcc(&file.db()).await
        } else {
            TursoStore::open(&file.db()).await
        };
        stores.push(Arc::new(s.unwrap()));
    }
    stores[0].migrate().await.unwrap();
    (file, stores)
}

/// A fresh schema, with the skip rule of `pg_store.rs`.
async fn postgres(tag: &str) -> Option<Vec<Arc<PgStore>>> {
    let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
        return None;
    };
    let schema = format!("race_{}_{tag}", std::process::id());
    let s = Arc::new(PgStore::open_in_schema(&url, &schema).await.unwrap());
    s.migrate().await.unwrap();
    Some(vec![s; OWNERS.len()])
}

macro_rules! on_every_backend {
    ($($race:ident),* $(,)?) => {
        mod plain_wal {$(
            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn $race() {
                let (_file, stores) = super::turso(concat!("wal-", stringify!($race)), false).await;
                super::$race(&stores).await;
            }
        )*}
        mod mvcc {$(
            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn $race() {
                let (_file, stores) = super::turso(concat!("mvcc-", stringify!($race)), true).await;
                super::$race(&stores).await;
            }
        )*}
        mod postgres {$(
            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn $race() {
                if let Some(stores) = super::postgres(stringify!($race)).await {
                    super::$race(&stores).await;
                }
            }
        )*}
    };
}

on_every_backend!(
    many_claimers,
    one_addressee_among_others,
    reassignments_against_claims,
    reassignments_against_a_renewal_and_takeovers,
    a_renewal_against_takeovers,
    a_release_against_renewals,
    many_creators,
    notes_against_the_creation_of_their_task,
);

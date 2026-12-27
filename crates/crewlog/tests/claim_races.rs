//! Creates, claims, renewals, reclaims, releases, reassignments, cancellations, reopens and
//! notes that hit one task at the same moment over separate connections: several stores on
//! one Turso file (plain WAL and MVCC), or the connection pool of one Postgres store. Also
//! claims of several tasks of one repo that has a limit, and of tasks that wait for others.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crewlog::{Error, Link, NewTask, Note, PgStore, Snapshot, Store, Task, TursoStore};
use tokio::sync::Barrier;
use tokio::task::JoinSet;

const OWNERS: [&str; 6] = ["w0", "w1", "w2", "w3", "w4", "w5"];
const ROUNDS: usize = 25;

/// Owner or assignee and version, then `now` and `ttl` where the call takes them.
#[derive(Clone, Copy, Debug)]
enum Op {
    ClaimLeased(&'static str, i64, i64, i64),
    Renew(&'static str, i64, i64, i64),
    Reclaim(&'static str, i64, i64, i64),
    Release(&'static str, i64, i64),
    Assign(Option<&'static str>, i64, i64),
    /// With the outcome last.
    Finish(&'static str, i64, i64, &'static str),
    Cancel(i64, i64),
    Reopen(i64, i64),
    /// Takes away the blocker that `blocker_of` names.
    Unblock,
}

fn blocker_of(id: &str) -> String {
    format!("before-{id}")
}

/// Asks again while the database is busy: a busy error writes nothing. A task that is for
/// someone else, waits for another one or is in a full repo counts as lost.
async fn run<S: Store>(s: &S, id: &str, op: Op) -> bool {
    loop {
        let done = match op {
            Op::ClaimLeased(who, v, now, ttl) => s.claim_task_leased(id, who, v, now, ttl).await,
            Op::Renew(who, v, now, ttl) => s.renew_lease(id, who, v, now, ttl).await,
            Op::Reclaim(who, v, now, ttl) => s.reclaim_expired(id, who, v, now, ttl).await,
            Op::Release(who, v, now) => s.release_task(id, who, v, now).await,
            Op::Assign(to, v, now) => s.assign_task(id, to, v, now).await,
            Op::Finish(who, v, now, how) => s.finish_task(id, who, v, now, how).await,
            Op::Unblock => s.remove_blocker(id, &blocker_of(id)).await,
            Op::Cancel(v, now) => s.cancel_task(id, v, now).await,
            Op::Reopen(v, now) => s.reopen_task(id, v, now).await,
        };
        match done {
            Err(Error::Busy { .. }) => {}
            Err(Error::Refused { code, .. })
                if matches!(&*code, "not_for_you" | "waiting" | "repo_full") =>
            {
                return false;
            }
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
    race_each(stores, ops.map(|op| (id.to_owned(), op))).await
}

/// `race` with a task for each op.
async fn race_each<S: Store + Send + Sync + 'static>(
    stores: &[Arc<S>],
    ops: [(String, Op); OWNERS.len()],
) -> Vec<bool> {
    let start = Arc::new(Barrier::new(ops.len()));
    let running: Vec<_> = ops
        .into_iter()
        .zip(stores)
        .map(|((id, op), s)| {
            let (start, s) = (Arc::clone(&start), Arc::clone(s));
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

/// The open task: a cancellation, a reassignment or a claim, never two of them.
async fn a_cancellation_against_claims<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        stores[0].insert_task(&id, "contested", 0).await.unwrap();
        let mut ops = claims(0);
        ops[round % OWNERS.len()] = Op::Cancel(0, 100);
        ops[(round + 3) % OWNERS.len()] = Op::Assign(Some("box"), 0, 100);
        let won = race(stores, &id, ops).await;
        assert_eq!(wins(&won), 1, "{id}: {won:?}");
        let t = the_task(stores, &id).await;
        let winner = ops[won.iter().position(|w| *w).unwrap()];
        let state = match winner {
            Op::Cancel(..) => "cancelled",
            Op::ClaimLeased(..) => "claimed",
            _ => "open",
        };
        assert_eq!((t.state.as_str(), t.version), (state, 1), "{id}: {won:?}");
    }
}

/// A claim in its last second: the holder finishes or renews it by a clock that still has it
/// live, while others cancel it and take it over by one that has it ended.
async fn a_cancellation_against_the_holder_and_takeovers<S: Store + Send + Sync + 'static>(
    stores: &[Arc<S>],
) {
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        stores[0].insert_task(&id, "contested", 0).await.unwrap();
        assert!(run(&*stores[0], &id, Op::ClaimLeased("ann", 0, 100, 30)).await);
        let ops = [
            Op::Cancel(1, 130),
            Op::Cancel(1, 130),
            Op::Finish("ann", 1, 129, "done"),
            Op::Renew("ann", 1, 129, 500),
            Op::Reclaim("bob", 1, 130, 30),
            Op::Release("ann", 1, 129),
        ];
        let won = race(stores, &id, ops).await;
        let t = the_task(stores, &id).await;
        let cancels = wins(&won[..2]);
        match (t.state.as_str(), t.owner.as_deref(), t.version) {
            ("cancelled", None, 2) => assert_eq!((cancels, wins(&won)), (1, 1), "{id}: {won:?}"),
            // A renewal can come first and leave the others nothing to end, or be followed
            // by the finish or the release.
            ("done", Some("ann"), 1) => assert!(won[2] && cancels == 0, "{id}: {won:?}"),
            ("open", None, 2) => assert!(won[5] && cancels == 0, "{id}: {won:?}"),
            ("claimed", Some("ann"), 1) => assert_eq!(wins(&won), 1, "{id}: {won:?}"),
            ("claimed", Some("bob"), 2) => assert!(won[4] && wins(&won) == 1, "{id}: {won:?}"),
            other => panic!("{id}: {other:?} {won:?}"),
        }
    }
}

/// A cancelled task: of the reopens one wins, and a claim or a cancellation at the version
/// that the reopen gives can follow it, never one at the version from before.
async fn reopens_against_claims_and_cancellations<S: Store + Send + Sync + 'static>(
    stores: &[Arc<S>],
    cancel: bool,
) {
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        stores[0].insert_task(&id, "contested", 0).await.unwrap();
        assert!(run(&*stores[0], &id, Op::Cancel(0, 50)).await);
        let mut ops = [
            Op::Reopen(1, 100),
            Op::Reopen(1, 100),
            Op::ClaimLeased("ann", 2, 100, 30),
            Op::ClaimLeased("bob", 1, 100, 30),
            Op::Cancel(2, 100),
            Op::Cancel(1, 100),
        ];
        if !cancel {
            ops[4] = Op::ClaimLeased("cat", 2, 100, 30);
            ops[5] = Op::Reopen(1, 100);
        }
        let won = race(stores, &id, ops).await;
        // Of the reopens one wins. With `cancel` the last two ops cancel, without it they
        // are another claim and another reopen.
        let reopened = won[0] || won[1] || (!cancel && won[5]);
        let reopens = wins(&won[..2]) + usize::from(!cancel && won[5]);
        assert!(reopened && reopens == 1, "{id}: {won:?}");
        assert!(!won[3] && !(cancel && won[5]), "{id}: {won:?}");
        let claimed = won[2] || (!cancel && won[4]);
        let cancelled = cancel && won[4];
        assert!(!(won[2] && won[4]), "{id}: {won:?}");
        let state = match (claimed, cancelled) {
            (true, _) => ("claimed", 3),
            (_, true) => ("cancelled", 3),
            _ => ("open", 2),
        };
        let t = the_task(stores, &id).await;
        assert_eq!((t.state.as_str(), t.version), state, "{id}: {won:?}");
        let ends = stores[0].snapshot().await.unwrap().task_ends;
        let of_task = ends.iter().filter(|e| e.task == id).count();
        assert_eq!(of_task, 1, "{id}: {ends:?}");
    }
}

async fn reopens_and_claims_and_cancellations<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    reopens_against_claims_and_cancellations(stores, true).await;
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

/// A task that waits for `blockers`.
fn blocked(id: &str, blockers: &[&str]) -> NewTask {
    let mut new = NewTask::new(id, "contested", "ann");
    new.blocked_by = blockers.iter().map(|b| (*b).into()).collect();
    new
}

/// Runs a creation on each store, all at the same moment. True for the one that made its
/// task, false for a task that was there, and `None` if a blocker was not. With `again` it
/// asks until the blocker is there.
async fn create_each<S: Store + Send + Sync + 'static>(
    stores: &[Arc<S>],
    new: [NewTask; OWNERS.len()],
    again: bool,
) -> Vec<Option<bool>> {
    let start = Arc::new(Barrier::new(new.len()));
    let running: Vec<_> = new
        .into_iter()
        .zip(stores)
        .map(|(new, s)| {
            let (start, s) = (Arc::clone(&start), Arc::clone(s));
            tokio::spawn(async move {
                start.wait().await;
                loop {
                    match s.create_task(&new, 0).await {
                        Ok(answer) => return Some(answer.created),
                        Err(Error::Refused { code, .. }) if code == "no_such_task" => {
                            if !again {
                                return None;
                            }
                            // Without a pause the ones that are too early keep the
                            // file busy for the one they wait for.
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        Err(Error::Busy { .. }) => {}
                        Err(e) => panic!("{e}"),
                    }
                }
            })
        })
        .collect();
    let mut made = Vec::new();
    for r in running {
        made.push(r.await.unwrap());
    }
    made
}

async fn blockers_of<S: Store>(stores: &[Arc<S>], id: &str) -> Option<Vec<String>> {
    let t = stores[0].get_task(id).await.unwrap()?;
    Some(t.blocked_by.into_iter().map(|b| b.id).collect())
}

/// Six callers send one task, each with other blockers. The task gets those of the one that
/// made it and no others.
async fn many_creators_with_links<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    let ids = ["b0", "b1", "b2", "b3", "b4", "b5"];
    for id in ids {
        assert_eq!(create(&*stores[0], &blocked(id, &[])).await, Some(true));
    }
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        let of = |i: usize| -> Vec<&str> { ids[..i].to_vec() };
        let new = std::array::from_fn(|i| blocked(&id, &of(i)));
        let made = create_each(stores, new, false).await;
        let winners: Vec<_> = (0..ids.len()).filter(|i| made[*i] == Some(true)).collect();
        assert_eq!(winners.len(), 1, "{id}: {made:?}");
        assert!(made.iter().all(Option::is_some), "{id}: {made:?}");
        let kept = blockers_of(stores, &id).await.unwrap();
        assert_eq!(kept, of(winners[0]), "{id}: {made:?}");
    }
}

/// A chain whose six tasks are all made at one moment. A task is there with its link, or it
/// was refused because the one before it was not there yet. Whoever asks again gets it.
async fn a_chain_that_is_made_at_one_moment<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    for round in 0..ROUNDS {
        let again = round % 2 == 0;
        let id = |i: usize| format!("t{round}-{i}");
        let new = std::array::from_fn(|i| match i {
            0 => blocked(&id(0), &[]),
            _ => blocked(&id(i), &[&id(i - 1)]),
        });
        let made = create_each(stores, new, again).await;
        assert_eq!(made[0], Some(true));
        for i in 1..made.len() {
            assert!(!again || made[i] == Some(true), "{}: {made:?}", id(i));
            let there = blockers_of(stores, &id(i)).await;
            let wanted = made[i].map(|_| vec![id(i - 1)]);
            assert_eq!(there, wanted, "{}: {made:?}", id(i));
        }
    }
}

/// Each of three pairs asks for two tasks that wait for each other. Neither can be first.
async fn two_tasks_that_name_each_other<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    for round in 0..ROUNDS {
        let id = |i: usize| format!("t{round}-{i}");
        let new = std::array::from_fn(|i| blocked(&id(i), &[&id(i ^ 1)]));
        let made = create_each(stores, new, false).await;
        assert_eq!(made, [None; OWNERS.len()]);
    }
    assert!(stores[0].list_tasks(None).await.unwrap().is_empty());
}

/// The one blocker of a task is done, fails or is taken away at the moment at which five ask
/// for the task. It is open, or a claim that nobody could have today has ended.
async fn the_end_of_a_blocker_against_claims<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    let mut board = Snapshot::default();
    for round in 0..ROUNDS {
        let mut wanted = Task::new(format!("t{round}"), "contested");
        let mut blocker = Task::new(blocker_of(&wanted.id), "x");
        for (t, held, until) in [
            (&mut wanted, round % 2 == 1, 100),
            (&mut blocker, true, 500),
        ] {
            if held {
                t.state = "claimed".into();
                t.owner = Some("ann".into());
                t.lease_until = Some(until);
            }
        }
        board.links.push(Link::new(&wanted.id, &blocker.id));
        board.tasks.extend([wanted, blocker]);
    }
    // With this time a restore raises each version by one.
    stores[0].restore(&board, 0).await.unwrap();
    for round in 0..ROUNDS {
        let id = format!("t{round}");
        let ask = |who| match round % 2 {
            0 => Op::ClaimLeased(who, 1, 100, 30),
            _ => Op::Reclaim(who, 1, 100, 30),
        };
        let mut ops = OWNERS.map(|who| (id.clone(), ask(who)));
        ops[0] = match round % 3 {
            0 => (blocker_of(&id), Op::Finish("ann", 1, 100, "done")),
            1 => (blocker_of(&id), Op::Finish("ann", 1, 100, "failed")),
            _ => (id.clone(), Op::Unblock),
        };
        let won = race_each(stores, ops).await;
        assert!(won[0], "{id}: {won:?}");
        let early = wins(&won[1..]);
        let late = run(&*stores[0], &id, ask("late")).await;
        let wanted = usize::from(round % 3 != 1);
        assert_eq!(early + usize::from(late), wanted, "{id}: {won:?}, {late}");
        let version = 1 + i64::try_from(wanted).unwrap();
        assert_eq!(the_task(stores, &id).await.version, version, "{id}");
    }
}

/// Which tasks each one waits for: a chain of five, and a diamond.
const DRAINED: [&[usize]; 9] = [&[], &[0], &[1], &[2], &[3], &[], &[5], &[5], &[6, 7]];

/// Asks for every unfinished task, ready or not, until all are done. The first time that it is
/// told to wait, it stops at `told` until all are there. `ending` says of which tasks someone
/// has begun to write the end: only then may what waits for them begin.
async fn drain<S: Store>(
    s: &S,
    who: &'static str,
    told: &Barrier,
    ending: &[AtomicBool; DRAINED.len()],
) {
    let mut asked_early = false;
    loop {
        let tasks = s.list_tasks(None).await.unwrap();
        if tasks.iter().all(|t| t.state == "done") {
            return;
        }
        for t in tasks {
            if matches!(&*t.state, "claimed" | "done") {
                continue;
            }
            match s.claim_task_leased(&t.id, who, t.version, 100, 30).await {
                Ok(true) => {}
                Ok(false) | Err(Error::Busy { .. }) => continue,
                Err(Error::Refused { code, .. }) if code == "waiting" => {
                    if !asked_early {
                        asked_early = true;
                        told.wait().await;
                    }
                    continue;
                }
                Err(e) => panic!("{e}"),
            }
            let i: usize = t.id.parse().unwrap();
            let ended = |blocker: &usize| ending[*blocker].load(Ordering::SeqCst);
            assert!(DRAINED[i].iter().all(ended), "{who} began {i} too early");
            tokio::time::sleep(Duration::from_millis(2)).await;
            ending[i].store(true, Ordering::SeqCst);
            assert!(run(s, &t.id, Op::Finish(who, 1, 110, "done")).await);
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// The first store holds the first task of the chain and that of the diamond until the workers
/// on the other five were each told to wait. Without that, a worker that has the file for itself
/// can come to every task when it is ready, and nobody ever asks too early.
async fn workers_that_drain_a_chain_and_a_diamond<S: Store + Send + Sync + 'static>(
    stores: &[Arc<S>],
) {
    for (i, blockers) in DRAINED.iter().enumerate() {
        let blockers: Vec<_> = blockers.iter().map(usize::to_string).collect();
        let blockers: Vec<_> = blockers.iter().map(String::as_str).collect();
        let new = blocked(&i.to_string(), &blockers);
        assert_eq!(create(&*stores[0], &new).await, Some(true));
    }
    let (lead, firsts) = (&*stores[0], ["0", "5"]);
    for id in firsts {
        assert!(run(lead, id, Op::ClaimLeased("lead", 0, 100, 30)).await);
    }
    let ending: Arc<[AtomicBool; DRAINED.len()]> = Arc::default();
    let told = Arc::new(Barrier::new(stores.len()));
    let mut workers = JoinSet::new();
    for (who, s) in OWNERS.into_iter().zip(stores).skip(1) {
        let (s, told, ending) = (Arc::clone(s), Arc::clone(&told), Arc::clone(&ending));
        workers.spawn(async move { drain(&*s, who, &told, &ending).await });
    }
    let drained = async {
        tokio::select! {
            _ = told.wait() => {}
            ended = workers.join_next() => panic!("one did not have to wait: {ended:?}"),
        }
        for id in firsts {
            ending[id.parse::<usize>().unwrap()].store(true, Ordering::SeqCst);
            assert!(run(lead, id, Op::Finish("lead", 1, 110, "done")).await);
        }
        while let Some(ended) = workers.join_next().await {
            ended.unwrap();
        }
    };
    let in_time = tokio::time::timeout(Duration::from_secs(60), drained).await;
    in_time.expect("the workers do not drain the board");
    let tasks = stores[0].list_tasks(None).await.unwrap();
    let once = tasks.iter().all(|t| (&*t.state, t.version) == ("done", 1));
    assert!(once && tasks.len() == DRAINED.len(), "{tasks:?}");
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

async fn insert_in<S: Store>(s: &S, id: &str, repo: &str) {
    let mut new = NewTask::new(id, "contested", "ann");
    new.repo = Some(repo.into());
    assert_eq!(create(s, &new).await, Some(true));
}

/// Six ask for six tasks of one repo at once, half of them open and half with a claim that
/// has ended. There is room for `round % 4` of them.
async fn claims_and_takeovers_under_one_limit<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    for round in 0..ROUNDS {
        let (repo, room) = (format!("web{round}"), round % 4);
        let mut ops = Vec::new();
        for (i, who) in OWNERS.into_iter().enumerate() {
            let id = format!("{repo}-{i}");
            insert_in(&*stores[0], &id, &repo).await;
            ops.push(if i % 2 == 0 {
                (id, Op::ClaimLeased(who, 0, 130, 30))
            } else {
                assert!(run(&*stores[0], &id, Op::ClaimLeased("ann", 0, 100, 30)).await);
                (id, Op::Reclaim(who, 1, 130, 30))
            });
        }
        let limit = i64::try_from(room).unwrap();
        stores[0].set_repo_limit(&repo, Some(limit)).await.unwrap();
        let won = race_each(stores, ops.try_into().unwrap()).await;
        assert_eq!(wins(&won), room, "{repo}: {won:?}");
        let listed = stores[0].list_repos(130).await.unwrap();
        let listed = listed.iter().find(|r| r.repo == repo).unwrap();
        assert_eq!(
            (listed.limit, listed.claimed),
            (Some(limit), limit),
            "{repo}"
        );
    }
}

/// Asks until the task is there. Nobody else wants it, so it is won or its repo is full.
async fn claim_new<S: Store>(s: &S, id: &str) -> bool {
    loop {
        match s.claim_task_leased(id, "ann", 0, 100, 30).await {
            Ok(true) => return true,
            Ok(false) | Err(Error::Busy { .. }) => tokio::task::yield_now().await,
            Err(Error::Refused { code, .. }) if code == "repo_full" => return false,
            Err(e) => panic!("{e}"),
        }
    }
}

/// Three make a task each in a repo with room for one claim, and three claim them at that
/// very moment.
async fn claims_of_tasks_that_are_being_made<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    for round in 0..ROUNDS {
        let repo = format!("web{round}");
        stores[0].set_repo_limit(&repo, Some(1)).await.unwrap();
        let start = Arc::new(Barrier::new(stores.len()));
        let running: Vec<_> = (0..stores.len())
            .map(|i| {
                let (start, s, repo) = (Arc::clone(&start), Arc::clone(&stores[i]), repo.clone());
                tokio::spawn(async move {
                    let id = format!("{repo}-{}", i / 2);
                    start.wait().await;
                    if i % 2 == 0 {
                        insert_in(&*s, &id, &repo).await;
                        return false;
                    }
                    claim_new(&*s, &id).await
                })
            })
            .collect();
        let mut won = Vec::new();
        for r in running {
            won.push(r.await.unwrap());
        }
        assert_eq!(wins(&won), 1, "{repo}: {won:?}");
    }
}

/// Numbers that look random and are the same in every run.
struct Rolls(u64);

impl Rolls {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap() % n
    }
}

/// In every round six calls that nobody chose hit five tasks of one repo with room for two,
/// all at one second. Between the rounds some leases end.
async fn random_calls_under_one_limit<S: Store + Send + Sync + 'static>(stores: &[Arc<S>]) {
    for i in 0..5 {
        insert_in(&*stores[0], &format!("t{i}"), "web").await;
    }
    stores[0].set_repo_limit("web", Some(2)).await.unwrap();
    let (mut rolls, mut now, mut full) = (Rolls(7), 100, 0);
    for round in 0..4 * ROUNDS {
        now += 1;
        let tasks = stores[0].list_tasks(None).await.unwrap();
        let ops = OWNERS.map(|who| {
            let t = &tasks[rolls.below(tasks.len())];
            let holder = OWNERS.iter().find(|o| t.owner.as_deref() == Some(**o));
            let (holder, v) = (holder.copied().unwrap_or(who), t.version);
            let ttl = i64::try_from(rolls.below(5)).unwrap();
            let op = match (t.state.as_str(), rolls.below(4)) {
                ("open", _) => Op::ClaimLeased(who, v, now, ttl),
                (_, 0) => Op::Renew(holder, v, now, ttl),
                (_, 1) => Op::Release(holder, v, now),
                _ => Op::Reclaim(who, v, now, ttl),
            };
            (t.id.clone(), op)
        });
        let won = race_each(stores, ops).await;
        let claimed = stores[0].list_repos(now).await.unwrap()[0].claimed;
        assert!(claimed <= 2, "round {round}: {claimed} claimed, {won:?}");
        full += usize::from(claimed == 2);
    }
    assert!(full > ROUNDS, "the repo was full only {full} times");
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

/// The URL and the name of a schema, with the skip rule of `pg_store.rs`.
fn url_and_schema(tag: &str) -> Option<(String, String)> {
    let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
        return None;
    };
    Some((url, format!("race_{}_{tag}", std::process::id())))
}

async fn postgres(tag: &str) -> Option<Vec<Arc<PgStore>>> {
    let (url, schema) = url_and_schema(tag)?;
    let s = Arc::new(PgStore::open_in_schema(&url, &schema).await.unwrap());
    s.migrate().await.unwrap();
    Some(vec![s; OWNERS.len()])
}

/// The isolation levels that a database can have by default.
const LEVELS: [&str; 3] = ["read committed", "repeatable read", "serializable"];

/// Two stores as two servers would have them, one that holds its database and one that does
/// not. A database can have a stricter isolation level than Postgres has by itself.
async fn two_postgres_stores(tag: &str, level: &str) -> Option<[Arc<PgStore>; OWNERS.len()]> {
    let tag = format!("{tag}_{}", level.replace(' ', "_"));
    let (url, schema) = url_and_schema(&tag)?;
    let holder = PgStore::open_in_schema(&url, &schema).await.unwrap();
    holder.hold().await.unwrap();
    holder.migrate().await.unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    let level = level.replace(' ', "%5C%20");
    let options = format!("-csearch_path%3D{schema}%20-cdefault_transaction_isolation%3D{level}");
    let other = PgStore::open(&format!("{url}{sep}options={options}")).await;
    let (holder, other) = (Arc::new(holder), Arc::new(other.unwrap()));
    Some(std::array::from_fn(|i| {
        Arc::clone(if i < 2 { &holder } else { &other })
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_postgres_stores_reopen_a_task_once() {
    for level in LEVELS {
        if let Some(stores) = two_postgres_stores("reopen", level).await {
            // Without the cancellations: one is a single statement, which a stricter level
            // answers with an error when it loses, as it does for every such write.
            reopens_against_claims_and_cancellations(&stores, false).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_postgres_stores_keep_one_limit() {
    for level in LEVELS {
        if let Some(stores) = two_postgres_stores("limit", level).await {
            claims_and_takeovers_under_one_limit(&stores).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_postgres_stores_make_tasks_with_all_their_links() {
    for level in LEVELS {
        if let Some(stores) = two_postgres_stores("links", level).await {
            two_tasks_that_name_each_other(&stores).await;
            a_chain_that_is_made_at_one_moment(&stores).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_postgres_stores_wait_for_the_same_blockers() {
    for level in LEVELS {
        if let Some(stores) = two_postgres_stores("blockers", level).await {
            the_end_of_a_blocker_against_claims(&stores).await;
        }
    }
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
    a_cancellation_against_claims,
    a_cancellation_against_the_holder_and_takeovers,
    reopens_and_claims_and_cancellations,
    many_claimers,
    one_addressee_among_others,
    reassignments_against_claims,
    reassignments_against_a_renewal_and_takeovers,
    a_renewal_against_takeovers,
    a_release_against_renewals,
    many_creators,
    many_creators_with_links,
    a_chain_that_is_made_at_one_moment,
    two_tasks_that_name_each_other,
    notes_against_the_creation_of_their_task,
    claims_and_takeovers_under_one_limit,
    claims_of_tasks_that_are_being_made,
    random_calls_under_one_limit,
    the_end_of_a_blocker_against_claims,
    workers_that_drain_a_chain_and_a_diamond,
);

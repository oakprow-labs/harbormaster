//! Agents that die while they hold a task, on a real server.
//!
//! The agent is a shell that counts itself and waits until the test lets it end. The test
//! claims in its name, through the server's own queue, which is given the time of a claim:
//! so a claim can have ended long ago.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use harbormaster::WriterQueue;
use harbormaster_client::Client;
use harbormaster_waker::config::Config;
use harbormaster_waker::run::End;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

use crate::commands::well;
use crate::place::{Folder, Waker, config, queued_board, shell, task, until};

const LEASE: i64 = 900;

/// Counts itself, waits to be told to end, and ends without a word about its task.
const DIES: &str = "echo run >> runs; \
    while [ -e $PWD ] && [ ! -e go ]; do sleep 0.05; done; rm -f go";

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(since.as_secs()).unwrap()
}

/// The time of a claim that ends `ago` seconds ago.
fn ended(ago: i64) -> i64 {
    now() - LEASE - ago
}

struct Scene {
    server: SocketAddr,
    client: Client,
    queue: WriterQueue,
    state: Folder,
    work: Folder,
    text: String,
}

impl Scene {
    /// A task `t1` for pc/alice, whose agent dies, and the session pc/marker.
    async fn new() -> Self {
        let (server, mut client, queue) = queued_board().await;
        task(&mut client, "t1", "pc/alice").await;
        let (state, work) = (Folder::new(), Folder::new());
        // Once for each task, so that each mark is a look at a new one.
        let marker = shell("pc/marker", &work, "echo run >> marks") + "starts-per-task = 1\n";
        let text = shell("pc/alice", &work, DIES) + &marker;
        Self {
            server,
            client,
            queue,
            state,
            work,
            text,
        }
    }

    fn config(&self) -> Config {
        config(&self.text)
    }

    async fn claim(&self, version: i64, at: i64) {
        let claimed = self
            .queue
            .claim_task_leased("t1", "pc/alice", version, at, LEASE);
        assert!(claimed.await.unwrap());
    }

    async fn take_over(&self, version: i64, at: i64) {
        let taken = self
            .queue
            .reclaim_expired("t1", "pc/alice", version, at, LEASE);
        assert!(taken.await.unwrap());
    }

    async fn runs(&self, times: usize) {
        until("a run", || self.work.lines("runs") >= times).await;
    }

    async fn dies(&self, waker: &Waker, times: usize) {
        self.work.write("go", "");
        waker.says_times("pc/alice: the run is over", times).await;
    }

    /// Starts pc/marker and waits for it, so that the waker has looked since.
    async fn looked(&mut self, id: &str) {
        let before = self.work.lines("marks");
        task(&mut self.client, id, "pc/marker").await;
        until("the marker", || self.work.lines("marks") > before).await;
    }

    async fn status(&self) -> String {
        self.state.write("config", &self.text);
        let config = format!("{}/config", self.state.0.display());
        let folder = self.state.0.to_str().unwrap();
        well(&["status", &self.server.to_string(), &config, folder]).await
    }
}

/// Where a request waits until the test lets it on.
struct Gate {
    reached: oneshot::Receiver<()>,
    let_on: oneshot::Sender<()>,
}

type Held = Arc<Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>>;

/// A way to `server` that holds back request number `number` of `op`.
async fn gate(server: SocketAddr, op: &'static str, number: usize) -> (SocketAddr, Gate) {
    let (reached, is_reached) = oneshot::channel();
    let (let_on, may_go) = oneshot::channel();
    let held: Held = Arc::new(Mutex::new(Some((reached, may_go))));
    let seen = Arc::new(AtomicUsize::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (held, seen) = (Arc::clone(&held), Arc::clone(&seen));
            tokio::spawn(async move {
                let (from, mut to) = stream.into_split();
                let (back, mut on) = TcpStream::connect(server).await.unwrap().into_split();
                let mut requests = BufReader::new(from).lines();
                let mut replies = BufReader::new(back).lines();
                while let Ok(Some(request)) = requests.next_line().await {
                    let parsed: Value = serde_json::from_str(&request).unwrap();
                    if parsed["op"] == op && seen.fetch_add(1, Ordering::Relaxed) + 1 == number {
                        let (reached, may_go) = held.lock().unwrap().take().unwrap();
                        reached.send(()).unwrap();
                        may_go.await.unwrap();
                    }
                    let _ = on.write_all(format!("{request}\n").as_bytes()).await;
                    let Ok(Some(reply)) = replies.next_line().await else {
                        return;
                    };
                    let _ = to.write_all(format!("{reply}\n").as_bytes()).await;
                }
            });
        }
    });
    let reached = is_reached;
    (addr, Gate { reached, let_on })
}

/// Runs a waker whose look is held at this request while pc/alice claims or takes over `t1`,
/// and expects that nobody is started for it.
async fn claimed_during_a_look(mut scene: Scene, op: &'static str, number: usize, version: i64) {
    let (through, gate) = gate(scene.server, op, number).await;
    let waker = Waker::start(through, scene.config(), &scene.state);
    gate.reached.await.unwrap();
    if version == 0 {
        scene.claim(version, now()).await;
    } else {
        scene.take_over(version, now()).await;
    }
    gate.let_on.send(()).unwrap();
    scene.looked("m1").await;
    let said = waker.said();
    assert!(!said.contains("pc/alice: started"), "{said}");
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn a_claim_made_between_the_two_lists_starts_no_second_agent() {
    claimed_during_a_look(Scene::new().await, "list_tasks", 2, 0).await;
}

#[tokio::test]
async fn an_open_task_claimed_after_the_lists_starts_no_second_agent() {
    claimed_during_a_look(Scene::new().await, "search_notes_pattern", 1, 0).await;
}

#[tokio::test]
async fn an_ended_claim_taken_over_after_the_lists_starts_no_second_agent() {
    let scene = Scene::new().await;
    scene.claim(0, ended(3600)).await;
    claimed_during_a_look(scene, "search_notes_pattern", 1, 1).await;
}

#[tokio::test]
async fn an_open_task_given_to_another_session_after_the_lists_starts_no_agent() {
    let mut scene = Scene::new().await;
    let (through, gate) = gate(scene.server, "search_notes_pattern", 1).await;
    let waker = Waker::start(through, scene.config(), &scene.state);
    gate.reached.await.unwrap();
    let given = scene.client.assign_task("t1", Some("pc/bob"), 0);
    assert!(given.await.unwrap());
    gate.let_on.send(()).unwrap();
    scene.looked("m1").await;
    let said = waker.said();
    assert!(!said.contains("pc/alice: started"), "{said}");
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn an_agent_that_dies_with_a_claim_every_time_is_started_as_often_as_a_task_may_be() {
    let mut scene = Scene::new().await;
    let waker = Waker::start(scene.server, scene.config(), &scene.state);
    scene.runs(1).await;
    scene.claim(0, ended(5000)).await;
    // The claim is over, but the run is not: no second agent beside it.
    waker.says("pc/alice: a run is not over").await;
    assert_eq!(scene.work.lines("runs"), 1);
    scene.dies(&waker, 1).await;

    // Each takeover comes after the end of the claim before it, and has ended long ago too.
    for (run, version, ago) in [(2, 1, 3000), (3, 2, 1000)] {
        scene.runs(run).await;
        scene.take_over(version, ended(ago)).await;
        scene.dies(&waker, run).await;
    }
    waker
        .says("pc/alice: task \"t1\" at version 3 had all its starts")
        .await;
    scene.looked("m1").await;
    assert_eq!(scene.work.lines("runs"), 3);
    let said = scene.status().await;
    assert!(
        said.contains("pc/alice: task \"t1\" at version 3 had all its starts"),
        "{said}"
    );

    // A person gives the task out again.
    assert!(
        scene
            .client
            .assign_task("t1", Some("pc/alice"), 3)
            .await
            .unwrap()
    );
    scene.runs(4).await;
    scene.dies(&waker, 4).await;
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn a_live_claim_starts_no_second_agent_also_after_a_restart_and_a_renewal() {
    let mut scene = Scene::new().await;
    // Ends in half a minute.
    scene.claim(0, now() - LEASE + 30).await;
    let waker = Waker::start(scene.server, scene.config(), &scene.state);
    scene.looked("m1").await;
    assert_eq!(scene.work.lines("runs"), 0);
    // The holder renews at the last moment.
    let renewed = scene
        .queue
        .renew_lease("t1", "pc/alice", 1, now() + 29, LEASE);
    assert!(renewed.await.unwrap());
    scene.looked("m2").await;
    assert!(matches!(waker.quit().await, Ok(End::Quit)));

    let waker = Waker::start(scene.server, scene.config(), &scene.state);
    scene.looked("m3").await;
    assert_eq!(scene.work.lines("runs"), 0);
    waker.quit().await.unwrap();
}

/// The server's clock decides, and a claim that has only just ended is left for a while.
#[tokio::test]
async fn a_claim_that_has_just_ended_is_left_alone() {
    let mut scene = Scene::new().await;
    scene.claim(0, ended(5)).await;
    let waker = Waker::start(scene.server, scene.config(), &scene.state);
    scene.looked("m1").await;
    assert_eq!(scene.work.lines("runs"), 0);
    waker.quit().await.unwrap();
}

#[tokio::test]
async fn a_claim_that_ended_while_no_waker_ran_starts_one_agent() {
    let mut scene = Scene::new().await;
    scene.claim(0, ended(120)).await;
    let waker = Waker::start(scene.server, scene.config(), &scene.state);
    scene.runs(1).await;
    scene.take_over(1, now()).await;
    scene.dies(&waker, 1).await;
    scene.looked("m1").await;
    assert_eq!(scene.work.lines("runs"), 1);
    waker.quit().await.unwrap();
}

/// A failed run makes the session wait, as for any other work.
#[tokio::test]
async fn an_agent_that_is_killed_with_a_claim_makes_its_session_wait() {
    let mut scene = Scene::new().await;
    scene.text = shell("pc/alice", &scene.work, "echo run >> runs; kill -9 $$");
    scene.claim(0, ended(3600)).await;
    let waker = Waker::start(scene.server, scene.config(), &scene.state);
    waker.says("pc/alice: the run failed").await;
    waker.says("pc/alice: waits after a run that failed").await;
    assert_eq!(scene.work.lines("runs"), 1);
    waker.quit().await.unwrap();
}

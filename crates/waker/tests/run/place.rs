//! A server, a folder for the waker and what the waker said.

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crewlog::{Store, connect};
use harbormaster::{Server, WriterQueue};
use harbormaster_client::{Client, NewTask, Note};
use harbormaster_waker::config::Config;
use harbormaster_waker::rules::SWITCH_TASK;
use harbormaster_waker::run::{End, RunError, run};
use harbormaster_waker::state_file::{StateError, StateFile};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// A folder that is gone after the test.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("harbormaster-waker-run-{}-{next}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        // The folder a program is started in has its real name.
        Self(fs::canonicalize(folder).unwrap())
    }

    pub fn write(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }

    pub fn lines(&self, name: &str) -> usize {
        self.read(name).lines().count()
    }

    /// The names of the waker's own files that start with `start`.
    pub fn names(&self, start: &str) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with(start))
            .collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub async fn server() -> SocketAddr {
    queued_server().await.0
}

/// A server, with the queue that it writes through.
async fn queued_server() -> (SocketAddr, WriterQueue) {
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    let queue = WriterQueue::new(Arc::new(db));
    let server = Server::bind("127.0.0.1:0", queue.clone()).await.unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    (addr, queue)
}

/// A server with the switch on.
pub async fn board() -> (SocketAddr, Client) {
    let (addr, client, _) = queued_board().await;
    (addr, client)
}

/// The same, with its queue, which takes the time of a claim from its caller.
pub async fn queued_board() -> (SocketAddr, Client, WriterQueue) {
    let (addr, queue) = queued_server().await;
    let mut client = Client::connect(addr).await.unwrap();
    task(&mut client, SWITCH_TASK, "nobody").await;
    (addr, client, queue)
}

pub async fn task(client: &mut Client, id: &str, assignee: &str) {
    let mut task = NewTask::new(id, "T", "person");
    task.assignee = Some(assignee.into());
    client.create_task(&task).await.unwrap();
}

/// Puts a note by `pc/eve` on `task`.
pub async fn ping(client: &mut Client, id: &str, task: &str, body: &str) {
    let note = Note::new(id, 1, "pc/eve", "handoff", body);
    client.insert_note_on_task(&note, task).await.unwrap();
}

/// A session whose program is a shell with this script, started in `folder`.
pub fn shell(name: &str, folder: &Folder, script: &str) -> String {
    let dir = folder.0.display();
    format!("[{name}]\nprogram = /bin/sh\narg = -c\narg = {script}\ndir = {dir}\n")
}

/// A script that leaves a process behind which ignores the request to end, with its id in
/// the file `inner`.
pub const LEAVES_A_STUBBORN_ONE: &str =
    "(trap '' TERM; while [ -e $PWD ]; do sleep 1; done) & echo $! > inner";

/// The config with this text, for tests that do not wait two seconds for each look.
pub fn config(text: &str) -> Config {
    let mut config = Config::parse(text).unwrap();
    config.poll = Duration::from_millis(20);
    config
}

/// A waker that runs inside the test.
pub struct Waker {
    said: Arc<Mutex<Vec<String>>>,
    /// The error it ended with, if it did.
    failed: Arc<Mutex<String>>,
    quit: oneshot::Sender<()>,
    ended: JoinHandle<Result<End, RunError>>,
}

impl Waker {
    pub fn start(server: SocketAddr, config: Config, folder: &Folder) -> Self {
        let said = Arc::new(Mutex::new(Vec::new()));
        let (quit, asked) = oneshot::channel::<()>();
        let (lines, folder) = (Arc::clone(&said), folder.0.clone());
        let failed = Arc::new(Mutex::new(String::new()));
        let error = Arc::clone(&failed);
        let ended = tokio::spawn(async move {
            let mut say = |line: &str| lines.lock().unwrap().push(line.to_owned());
            let mut asked = std::pin::pin!(async {
                let _ = asked.await;
            });
            let mut tries = 0;
            let ended = loop {
                match run(server, &config, &folder, &mut say, asked.as_mut()).await {
                    Err(RunError::State(StateError::InUse)) if tries < LOCK_TRIES => tries += 1,
                    ended => break ended,
                }
                tokio::time::sleep(LOCK_PAUSE).await;
            };
            if let Err(cause) = &ended {
                *error.lock().unwrap() = cause.to_string();
            }
            ended
        });
        Self {
            said,
            failed,
            quit,
            ended,
        }
    }

    /// Everything said so far.
    pub fn said(&self) -> String {
        self.said.lock().unwrap().join("\n")
    }

    /// Waits until a line with `text` was said `times` times.
    pub async fn says_times(&self, text: &str, times: usize) {
        let said = || self.said().matches(text).count() >= times;
        is_in_time(|| said() || self.ended.is_finished()).await;
        if !said() {
            let failed = self.failed.lock().unwrap();
            panic!(
                "waited too long for {text:?}, or the waker ended ({failed}), after:
{}",
                self.said()
            );
        }
    }

    pub async fn says(&self, text: &str) {
        self.says_times(text, 1).await;
    }

    pub async fn quit(self) -> Result<End, RunError> {
        let _ = self.quit.send(());
        in_time("the end after quit", self.ended).await.unwrap()
    }

    /// Waits until it ends by itself.
    pub async fn end(self) -> Result<End, RunError> {
        in_time("the end", self.ended).await.unwrap()
    }
}

/// How often to try again for a lock on the state file. A program that another test is just
/// starting holds a copy of it for a moment after it was let go.
pub const LOCK_TRIES: u32 = 500;
pub const LOCK_PAUSE: Duration = Duration::from_millis(10);

/// The state file in this folder, once no other test's program holds its lock.
pub async fn state_file(folder: &Folder) -> StateFile {
    let path = folder.0.join("state");
    for _ in 0..LOCK_TRIES {
        match StateFile::open(&path) {
            Err(StateError::InUse) => tokio::time::sleep(LOCK_PAUSE).await,
            opened => return opened.unwrap(),
        }
    }
    StateFile::open(&path).unwrap()
}

/// The time limit of every wait. Only a failure reaches it.
const LIMIT: Duration = Duration::from_secs(120);

async fn in_time<T>(what: &str, wait: impl Future<Output = T>) -> T {
    match tokio::time::timeout(LIMIT, wait).await {
        Ok(value) => value,
        Err(_) => panic!("waited too long for {what}"),
    }
}

/// Waits until `is_so`; false if that takes too long.
async fn is_in_time(mut is_so: impl FnMut() -> bool) -> bool {
    let wait = async {
        while !is_so() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(LIMIT, wait).await.is_ok()
}

pub async fn until(what: &str, is_so: impl FnMut() -> bool) {
    assert!(is_in_time(is_so).await, "waited too long for {what}");
}

/// Whether the process whose id is in this file is running. One that has ended and that
/// nobody has collected yet is not.
pub fn is_running(file: &Path) -> bool {
    let pid = fs::read_to_string(file).unwrap();
    let output = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid.trim()])
        .output()
        .unwrap();
    let state = String::from_utf8(output.stdout).unwrap();
    !matches!(state.trim().chars().next(), None | Some('Z'))
}

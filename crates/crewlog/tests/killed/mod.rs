//! Runs a test as a program of its own and kills it with `kill -9`. That test must be called
//! `the_program_that_is_killed`, work on the database in `URL`, and call `say_stored` with a
//! number that rises for each write that it was told is stored.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use crewlog::PgStore;

/// The database that the killed program works on.
pub const URL: &str = "CREWLOG_CRASH_TEST_URL";

pub fn say_stored(number: i64) {
    let line = format!("\nstored {number}\n");
    std::io::stdout().write_all(line.as_bytes()).unwrap();
}

/// Starts the program, kills it and gives the last number it named.
pub fn run_and_kill(url: &str, cycle: u32) -> i64 {
    let mut program = Command::new(std::env::current_exe().unwrap())
        .args(["the_program_that_is_killed", "--exact", "--nocapture"])
        .env(URL, url)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = BufReader::new(program.stdout.take().unwrap()).lines();
    let (send, told) = channel::<i64>();
    let reader = std::thread::spawn(move || {
        for line in lines.map_while(Result::ok) {
            if let Some(number) = line.strip_prefix("stored ") {
                send.send(number.parse().unwrap()).unwrap();
            }
        }
    });
    let next = |told: &Receiver<i64>| told.recv().expect("the program must run until the kill");
    next(&told);
    std::thread::sleep(Duration::from_millis(setting("HM_CYCLE_MS", 100).into()));
    told.try_iter().for_each(drop);
    next(&told);
    let since = Instant::now();
    let last = next(&told);
    // The kills hit different moments of a write, however long one takes here.
    std::thread::sleep(since.elapsed() * (cycle % 5) / 4);
    program.kill().unwrap();
    program.wait().unwrap();
    reader.join().unwrap();
    told.try_iter().last().unwrap_or(last)
}

fn setting(name: &str, default: u32) -> u32 {
    let set = std::env::var(name).ok();
    set.and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// How often to kill the program on each database.
pub fn cycles() -> u32 {
    setting("HM_CRASH_CYCLES", 5)
}

/// New databases: Turso, Turso with MVCC, and a schema of its own on Postgres.
pub struct Databases {
    dir: PathBuf,
    pub urls: Vec<String>,
}

impl Databases {
    pub async fn new(test: &str) -> Self {
        let name = format!("crewlog-{test}-crash-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| format!("turso://{}", dir.join(name).display());
        let mut urls = vec![file("plain.db"), file("mvcc.db?mvcc")];
        urls.extend(postgres(test).await);
        Self { dir, urls }
    }
}

impl Drop for Databases {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The URL of a schema of its own, with the skip rule of `pg_store.rs`.
async fn postgres(test: &str) -> Option<String> {
    let Ok(url) = std::env::var("HARBORMASTER_TEST_PG_URL") else {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping Postgres: HARBORMASTER_TEST_PG_URL is not set");
        return None;
    };
    let schema = format!("{test}_crash_{}", std::process::id());
    PgStore::open_in_schema(&url, &schema).await.unwrap();
    let sep = if url.contains('?') { '&' } else { '?' };
    Some(format!("{url}{sep}options=-csearch_path%3D{schema}"))
}

//! What the server says and leaves behind when it starts.

mod hang;

use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crewlog::{Note, Store, connect};

const SERVER: &str = env!("CARGO_BIN_EXE_harbormaster");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const LIMIT: Duration = Duration::from_secs(30);

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let name = format!("harbormaster-start-{tag}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        // The server prints the folder it is in, which may lie behind a link.
        #[cfg(unix)]
        let folder = folder.canonicalize().unwrap();
        Self(folder)
    }

    fn database(&self) -> PathBuf {
        self.0.join("crew.db")
    }

    fn url(&self) -> String {
        format!("turso://{}", self.database().display())
    }

    fn files(&self) -> Vec<String> {
        let mut files: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        files
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts a server and returns it with everything it said up to the line `listening on`.
fn listening(command: &mut Command) -> (Server, Vec<String>) {
    let mut child = command.stderr(Stdio::piped()).spawn().unwrap();
    let stderr = BufReader::new(child.stderr.take().unwrap());
    let server = Server(child);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in stderr.lines() {
            let _ = tx.send(line.unwrap());
        }
    });
    let mut said = Vec::new();
    while !said
        .last()
        .is_some_and(|l: &String| l.starts_with("harbormaster listening on "))
    {
        match rx.recv_timeout(LIMIT) {
            Ok(line) => said.push(line),
            Err(e) => panic!(
                "the server did not listen ({e}): {said:?}\n{}",
                hang::report(server.0.id())
            ),
        }
    }
    (server, said)
}

fn serve(url: &str) -> Command {
    let mut command = Command::new(SERVER);
    command.args([url, "127.0.0.1:0"]);
    command
}

fn board_line(said: &[String]) -> &str {
    let [board, listening] = said else {
        panic!("expected the board and then the address: {said:?}");
    };
    let address = listening.strip_prefix("harbormaster listening on ");
    assert!(
        address.is_some_and(|a| a.parse::<std::net::SocketAddr>().is_ok()),
        "{listening}"
    );
    board
}

fn says(url: &str) -> String {
    let (server, said) = listening(&mut serve(url));
    drop(server);
    board_line(&said).to_owned()
}

async fn fill(url: &str) {
    let db = connect(url).await.unwrap();
    db.insert_task("t1", "title", 0).await.unwrap();
    for id in ["n1", "n2"] {
        let note = Note::new(id, 1, "ann", "decision", "body");
        db.insert_note(&note, 0).await.unwrap();
    }
}

async fn says_whether_the_board_is_new(tag: &str, mode: &str) {
    let folder = Folder::new(tag);
    let url = format!("{}{mode}", folder.url());
    let path = folder.database().display().to_string();
    assert_eq!(
        says(&url),
        format!("harbormaster {VERSION}: made a new, empty board in {path} (tasks: 0, notes: 0)")
    );
    fill(&url).await;
    assert_eq!(
        says(&url),
        format!("harbormaster {VERSION}: opened the board in {path} (tasks: 1, notes: 2)")
    );
}

#[tokio::test]
async fn it_says_whether_it_made_the_turso_board_and_what_is_in_it() {
    says_whether_the_board_is_new("says", "").await;
}

#[tokio::test]
async fn it_says_whether_it_made_the_mvcc_board_and_what_is_in_it() {
    says_whether_the_board_is_new("says-mvcc", "?mvcc").await;
}

#[test]
fn it_says_the_absolute_path_of_a_database_named_by_a_relative_one() {
    let folder = Folder::new("relative");
    let mut command = serve("turso://crew.db");
    command.current_dir(&folder.0);
    let (server, said) = listening(&mut command);
    drop(server);
    let line = board_line(&said);
    let path = folder.database().display().to_string();
    assert!(line.contains(&format!(" in {path} (")), "{line}");
}

#[test]
fn it_says_that_a_board_in_memory_is_in_memory() {
    assert_eq!(
        says("turso://:memory:"),
        format!("harbormaster {VERSION}: made a new, empty board in memory (tasks: 0, notes: 0)")
    );
}

fn run(args: &[&str]) -> Output {
    let mut child = Command::new(SERVER)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let began = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if began.elapsed() > LIMIT {
            let _ = child.kill();
            panic!("{args:?} did not exit");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn a_busy_port_leaves_no_new_files() {
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = busy.local_addr().unwrap().to_string();
    for (tag, mode) in [("busy", ""), ("busy-mvcc", "?mvcc")] {
        let folder = Folder::new(tag);
        let out = run(&[&format!("{}{mode}", folder.url()), &address]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(said.starts_with("harbormaster: "), "{said}");
        assert_eq!(folder.files(), Vec::<String>::new(), "{said}");
    }
}

#[test]
fn an_address_that_is_refused_leaves_no_new_files() {
    let folder = Folder::new("public");
    let out = run(&[&folder.url(), "0.0.0.0:0"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(folder.files(), Vec::<String>::new());
}

/// The server closes first, so the old connection lingers on the port for a while.
#[cfg(unix)]
#[test]
fn a_server_takes_its_port_again_while_an_old_connection_fades() {
    use std::io::Read;

    let (server, said) = listening(&mut serve("turso://:memory:"));
    let address = said.last().unwrap().rsplit(' ').next().unwrap().to_owned();
    let mut client = TcpStream::connect(&address).unwrap();
    client.set_read_timeout(Some(LIMIT)).unwrap();
    ask(&client);
    drop(server);
    assert_eq!(client.read(&mut [0]).unwrap(), 0);
    drop(client);

    let mut again = Command::new(SERVER);
    again.args(["turso://:memory:", &address]);
    let (_server, said) = listening(&mut again);
    assert!(said.last().unwrap().ends_with(&address), "{said:?}");
}

/// Writes a note and waits for the reply, so the server has accepted the connection.
#[cfg(unix)]
fn ask(mut stream: &TcpStream) {
    use std::io::Write;

    let note = r#"{"op":"insert_note","id":"n","ts":1,"author":"a","kind":"k","body":"b"}"#;
    writeln!(stream, "{note}").unwrap();
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).unwrap();
    assert_eq!(reply, "{\"ok\":true}\n");
}

/// The database never answers, so the server stays in the middle of its start. Its port is
/// taken by then, and nobody is let in.
#[test]
fn nobody_can_connect_before_the_database_is_ready() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("postgres://nobody@{}/crew", silent.local_addr().unwrap());
    let free = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = free.local_addr().unwrap();
    drop(free);
    let child = Command::new(SERVER)
        .args([&url, &address.to_string()])
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _server = Server(child);
    let _asked = silent.accept().unwrap();
    assert!(TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err());
}

#[test]
fn version_and_help_are_printed_to_standard_output() {
    for (argument, starts) in [
        ("--version", format!("harbormaster {VERSION}\n")),
        ("--help", "usage: harbormaster <database-url>".to_owned()),
    ] {
        let out = run(&[argument]);
        let said = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(0), "{argument}");
        assert!(said.starts_with(&starts), "{argument}: {said}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{argument}");
    }
}

#[cfg(unix)]
mod modes {
    use std::fs::{Permissions, metadata, set_permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    use crewlog::TursoStore;

    use super::*;

    fn mode(file: &Path) -> u32 {
        metadata(file).unwrap().permissions().mode() & 0o777
    }

    fn assert_private(folder: &Folder, database: &[&str]) {
        for name in database {
            let file = folder.0.join(name);
            assert_eq!(mode(&file), 0o600, "{name} of {:?}", folder.files());
        }
    }

    /// Starts a server, lets it write, and looks at the files while it still runs.
    fn write_and_look(url: &str, look: impl FnOnce()) {
        let (server, said) = listening(&mut serve(url));
        let address = said.last().unwrap().rsplit(' ').next().unwrap();
        ask(&TcpStream::connect(address).unwrap());
        look();
        drop(server);
    }

    #[test]
    fn a_new_database_and_its_wal_are_for_their_owner_alone() {
        let folder = Folder::new("mode");
        let files = ["crew.db", "crew.db-wal"];
        write_and_look(&folder.url(), || assert_private(&folder, &files));
        assert_private(&folder, &["crew.db"]);
    }

    #[test]
    fn a_new_mvcc_database_and_its_log_are_for_their_owner_alone() {
        let folder = Folder::new("mode-mvcc");
        let url = format!("{}?mvcc", folder.url());
        let files = ["crew.db", "crew.db-log", "crew.db-wal"];
        write_and_look(&url, || assert_private(&folder, &files));
        assert_private(&folder, &files);
    }

    fn size(file: &Path) -> u64 {
        metadata(file).unwrap().len()
    }

    #[test]
    fn a_wal_left_by_a_lost_database_gives_way_to_a_private_one() {
        let folder = Folder::new("mode-lost");
        let wal = folder.0.join("crew.db-wal");
        write_and_look(&folder.url(), || {});
        assert!(size(&wal) > 0, "no data is left in the WAL");
        std::fs::remove_file(folder.database()).unwrap();
        let files = ["crew.db", "crew.db-wal"];
        write_and_look(&folder.url(), || {
            assert!(size(&wal) > 0);
            assert_private(&folder, &files);
        });
    }

    /// An empty file holds no database yet, so what is made beside it is new.
    #[test]
    fn the_logs_made_for_an_empty_file_are_for_their_owner_alone() {
        for (tag, query, log) in [
            ("mode-empty", "", "crew.db-wal"),
            ("mode-empty-mvcc", "?mvcc", "crew.db-log"),
        ] {
            let folder = Folder::new(tag);
            std::fs::write(folder.database(), "").unwrap();
            set_permissions(folder.database(), Permissions::from_mode(0o640)).unwrap();
            write_and_look(&format!("{}{query}", folder.url()), || {
                assert_private(&folder, &[log, "crew.db-wal"]);
                assert_eq!(mode(&folder.database()), 0o640);
            });
        }
    }

    /// A clean stop leaves empty logs with the usual mode, which the new database would fill.
    #[test]
    fn empty_logs_beside_a_lost_or_empty_database_are_made_private() {
        for (tag, query, logs) in [
            ("mode-left", "", &["crew.db-wal"][..]),
            ("mode-left-mvcc", "?mvcc", &["crew.db-log", "crew.db-wal"]),
        ] {
            for database in [None, Some("")] {
                let folder = Folder::new(tag);
                if let Some(content) = database {
                    std::fs::write(folder.database(), content).unwrap();
                }
                for log in logs {
                    let log = folder.0.join(log);
                    std::fs::write(&log, "").unwrap();
                    set_permissions(&log, Permissions::from_mode(0o644)).unwrap();
                }
                let url = format!("{}{query}", folder.url());
                write_and_look(&url, || assert_private(&folder, logs));
            }
        }
    }

    /// The first start was cut off after the database had its name and before the modes of
    /// its logs were set. The database has its header by then, but no table.
    #[tokio::test]
    async fn the_start_after_one_that_was_cut_off_makes_the_logs_private() {
        for (tag, empty_file) in [("mode-cut", false), ("mode-cut-empty", true)] {
            let folder = Folder::new(tag);
            let database = folder.database();
            if empty_file {
                std::fs::write(&database, "").unwrap();
            }
            let store = TursoStore::open_mvcc(database.to_str().unwrap()).await;
            drop(store.unwrap());
            assert!(size(&database) > 0, "{tag}: the database has no header");
            let logs = ["crew.db-log", "crew.db-wal"];
            for log in logs {
                set_permissions(folder.0.join(log), Permissions::from_mode(0o644)).unwrap();
            }
            let url = format!("{}?mvcc", folder.url());
            write_and_look(&url, || assert_private(&folder, &logs));
        }
    }

    #[test]
    fn a_new_database_behind_a_link_is_for_its_owner_alone() {
        for (tag, mode) in [("mode-link", ""), ("mode-link-mvcc", "?mvcc")] {
            let folder = Folder::new(tag);
            let link = folder.0.join("link.db");
            symlink(folder.database(), &link).unwrap();
            let url = format!("turso://{}{mode}", link.display());
            write_and_look(&url, || assert_private(&folder, &["crew.db"]));
        }
    }

    #[test]
    fn a_database_that_is_there_keeps_its_mode() {
        for (tag, query, log) in [
            ("kept", "", "crew.db-wal"),
            ("kept-mvcc", "?mvcc", "crew.db-log"),
        ] {
            let folder = Folder::new(tag);
            let url = format!("{}{query}", folder.url());
            write_and_look(&url, || {});
            let files: Vec<_> = ["crew.db", log]
                .map(|name| folder.0.join(name))
                .into_iter()
                .filter(|file| file.exists())
                .collect();
            for file in &files {
                set_permissions(file, Permissions::from_mode(0o640)).unwrap();
            }
            write_and_look(&url, || {
                for file in &files {
                    assert_eq!(mode(file), 0o640, "{}", file.display());
                }
            });
        }
    }
}

/// A start that is refused changes no byte and no mode of a file that is there.
#[cfg(unix)]
mod refused {
    use std::collections::BTreeMap;
    use std::fs::{Permissions, copy, metadata, read, remove_file, rename, set_permissions, write};
    use std::io::Write;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    use crewlog::Db;

    use super::*;

    type Files = BTreeMap<String, (u32, Vec<u8>)>;

    /// Every file with its mode and content. A link that leads to no file is left out.
    fn look(folder: &Folder) -> Files {
        let file = |name: String| {
            let path = folder.0.join(&name);
            let mode = metadata(&path).ok()?.permissions().mode() & 0o777;
            Some((name, (mode, read(&path).unwrap())))
        };
        folder.files().into_iter().filter_map(file).collect()
    }

    /// Modes that no start gives, so that a change shows.
    fn open_to_the_group(folder: &Folder) {
        for name in look(folder).into_keys() {
            set_permissions(folder.0.join(name), Permissions::from_mode(0o640)).unwrap();
        }
    }

    fn assert_refused(url: &str) {
        let out = run(&[url, "127.0.0.1:0"]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{url}: {said}");
    }

    /// Writes the notes `NAME-0` to `NAME-49` and waits for each reply.
    fn add_notes(address: &str, name: &str) {
        let mut stream = TcpStream::connect(address).unwrap();
        let mut replies = BufReader::new(stream.try_clone().unwrap());
        for id in ids(name) {
            let note = format!(
                r#"{{"op":"insert_note","id":"{id}","ts":1,"author":"a","kind":"k","body":"b"}}"#
            );
            writeln!(stream, "{note}").unwrap();
            let mut reply = String::new();
            replies.read_line(&mut reply).unwrap();
            assert_eq!(reply, "{\"ok\":true}\n");
        }
    }

    fn ids(name: &str) -> Vec<String> {
        (0..50).map(|i| format!("{name}-{i}")).collect()
    }

    fn assert_backup_has(address: &str, file: &Path, names: &[&str]) {
        let out = run(&["backup", address, file.to_str().unwrap()]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{said}");
        let board = std::fs::read_to_string(file).unwrap();
        for id in names.iter().flat_map(|name| ids(name)) {
            assert!(board.contains(&format!("\"{id}\"")), "{id} is lost");
        }
    }

    fn address(said: &[String]) -> String {
        said.last().unwrap().rsplit(' ').next().unwrap().to_owned()
    }

    async fn make_with_empty_logs(url: &str) {
        let Db::Turso(store) = connect(url).await.unwrap() else {
            panic!("{url} is not a Turso database");
        };
        store.migrate().await.unwrap();
        store.checkpoint().await.unwrap();
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Loss {
        Moved,
        Deleted,
        Emptied,
        /// Another, empty file took its place.
        Replaced,
    }

    /// A server runs, its database file is lost, and a second server is started on `second`.
    /// With `in_logs` the notes are in the logs, and otherwise the logs are empty.
    async fn second_server_changes_nothing(loss: Loss, query: &str, in_logs: bool, second: &str) {
        let scene = format!("{loss:?}{query}-{in_logs}-{second}").replace('?', "-");
        let folder = Folder::new(&scene);
        let elsewhere = Folder::new(&format!("{scene}-kept"));
        let database = folder.database();
        let kept = elsewhere.database();
        let url = format!("{}{query}", folder.url());
        if !in_logs {
            make_with_empty_logs(&url).await;
        }
        let (first, said) = listening(&mut serve(&url));
        let first_address = address(&said);
        if in_logs {
            add_notes(&first_address, "before");
        }
        if second != "crew.db" {
            symlink(&database, folder.0.join(second)).unwrap();
        }
        open_to_the_group(&folder);
        match loss {
            Loss::Moved => rename(&database, &kept).unwrap(),
            Loss::Deleted | Loss::Replaced => {
                copy(&database, &kept).unwrap();
                remove_file(&database).unwrap();
            }
            Loss::Emptied => {
                copy(&database, &kept).unwrap();
                write(&database, "").unwrap();
            }
        }
        if loss == Loss::Replaced {
            write(&database, "").unwrap();
            set_permissions(&database, Permissions::from_mode(0o640)).unwrap();
        }
        let there = look(&folder);
        let held = look(&elsewhere);

        assert_refused(&format!(
            "turso://{}{query}",
            folder.0.join(second).display()
        ));

        let mut after = look(&folder);
        if loss == Loss::Replaced && second != "crew.db" {
            // Turso writes its first page into the empty file before it finds the log in use.
            for name in ["crew.db", second] {
                after.get_mut(name).unwrap().1.clear();
            }
        }
        assert_unchanged(&there, after, &scene);
        assert!(
            look(&elsewhere) == held,
            "{scene}: the lost database changed"
        );

        let mut names = vec![];
        if in_logs {
            names.push("before");
            // Turso reads the first page of a small board from the database file.
            if loss != Loss::Emptied {
                assert_backup_has(&first_address, &elsewhere.0.join("running"), &names);
            }
        }
        if loss != Loss::Emptied {
            add_notes(&first_address, "after");
            names.push("after");
        }
        drop(first);
        rename(&kept, &database).unwrap();
        let (_again, said) = listening(&mut serve(&url));
        assert_backup_has(&address(&said), &elsewhere.0.join("again"), &names);
    }

    /// A new file is accepted only if a start left it before the modes were set too: what
    /// Turso makes before it finds a log in use, and the lock file of ADR 0084.
    fn assert_unchanged(before: &Files, mut after: Files, scene: &str) {
        after.retain(|name, _| {
            before.contains_key(name)
                || !(["crew.db", "crew.db.unfinished.lock"].contains(&name.as_str())
                    || name.starts_with("link.db"))
        });
        assert!(after == *before, "{scene}: {}", changes(before, &after));
    }

    fn changes(before: &Files, after: &Files) -> String {
        let short = |files: &Files| {
            let file = |(name, (mode, content)): (&String, &(u32, Vec<u8>))| {
                format!("{name} {mode:o} {} bytes", content.len())
            };
            files.iter().map(file).collect::<Vec<_>>().join(", ")
        };
        format!("[{}] became [{}]", short(before), short(after))
    }

    #[tokio::test]
    async fn a_second_server_beside_a_running_one_whose_database_is_lost_changes_nothing() {
        for loss in [Loss::Moved, Loss::Deleted, Loss::Emptied, Loss::Replaced] {
            for query in ["", "?mvcc"] {
                for in_logs in [true, false] {
                    second_server_changes_nothing(loss, query, in_logs, "crew.db").await;
                }
            }
        }
    }

    /// Turso puts the WAL beside the link but the MVCC log beside the database, so only the
    /// log is in use.
    #[tokio::test]
    async fn a_second_mvcc_server_behind_a_link_changes_nothing_either() {
        for loss in [Loss::Moved, Loss::Deleted, Loss::Emptied, Loss::Replaced] {
            for in_logs in [true, false] {
                second_server_changes_nothing(loss, "?mvcc", in_logs, "link.db").await;
            }
        }
    }

    /// The running server came through a link, so its WAL lies beside the link, and the one
    /// beside the database is free. The second server finds only the log in use.
    #[tokio::test]
    async fn a_server_refused_for_the_log_alone_does_not_change_the_wal() {
        for empty_log in [true, false] {
            let folder = Folder::new(&format!("log-in-use-{empty_log}"));
            let link = folder.0.join("link.db");
            symlink(folder.database(), &link).unwrap();
            let url = format!("turso://{}?mvcc", link.display());
            if empty_log {
                make_with_empty_logs(&url).await;
            }
            let (_first, _) = listening(&mut serve(&url));
            remove_file(folder.database()).unwrap();
            for name in ["crew.db", "crew.db-wal"] {
                write(folder.0.join(name), "").unwrap();
            }
            open_to_the_group(&folder);
            let there = look(&folder);

            assert_refused(&format!("{}?mvcc", folder.url()));

            let mut after = look(&folder);
            // As above, Turso fills the empty database file first.
            for name in ["crew.db", "link.db"] {
                after.get_mut(name).unwrap().1.clear();
            }
            assert_unchanged(&there, after, &format!("empty log: {empty_log}"));
        }
    }

    #[test]
    fn a_log_that_keeps_a_server_from_starting_is_left_as_it_is() {
        for query in ["", "?mvcc"] {
            for empty_database in [true, false] {
                let folder = Folder::new(&format!("log{query}-{empty_database}").replace('?', "-"));
                write(folder.0.join("crew.db-log"), "data").unwrap();
                if empty_database {
                    write(folder.database(), "").unwrap();
                }
                open_to_the_group(&folder);
                let there = look(&folder);
                assert_refused(&format!("{}{query}", folder.url()));
                assert_unchanged(&there, look(&folder), &format!("{query} {empty_database}"));
            }
        }
    }
}

fn postgres() -> Option<String> {
    let base = std::env::var("HARBORMASTER_TEST_PG_URL").ok();
    if base.is_none() {
        assert!(
            std::env::var("HARBORMASTER_REQUIRE_PG").is_err(),
            "HARBORMASTER_REQUIRE_PG is set but HARBORMASTER_TEST_PG_URL is not"
        );
        eprintln!("skipping: HARBORMASTER_TEST_PG_URL is not set");
    }
    base
}

fn psql(base: &str, sql: &str) -> String {
    let psql = std::env::var("HARBORMASTER_TEST_PSQL").unwrap_or_else(|_| "psql".into());
    let out = Command::new(psql)
        .args([base, "-qAt", "-v", "ON_ERROR_STOP=1", "-c", sql])
        .output()
        .expect("run psql");
    assert!(
        out.status.success(),
        "psql: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// The URL of a fresh, empty schema.
fn pg_schema(base: &str, schema: &str) -> String {
    psql(
        base,
        &format!("DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema}"),
    );
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}options=-csearch_path%3D{schema}")
}

#[tokio::test]
async fn it_names_the_postgres_database_and_host_but_no_password() {
    let Some(base) = postgres() else { return };
    let schema = format!("hm_start_says_{}", std::process::id());
    let url = pg_schema(&base, &schema);
    psql(
        &base,
        &format!(
            "DROP ROLE IF EXISTS {schema}; CREATE ROLE {schema} LOGIN PASSWORD 'not-to-be-said'; \
             ALTER SCHEMA {schema} OWNER TO {schema}"
        ),
    );
    let url = format!("{url}&user={schema}&password=not-to-be-said");
    let database = psql(&base, "SELECT current_database()");

    let new = says(&url);
    let found =
        format!("harbormaster {VERSION}: made a new, empty board in database {database} on ");
    assert!(new.starts_with(&found), "{new}");
    assert!(new.ends_with(" (tasks: 0, notes: 0)"), "{new}");
    assert!(!new.contains("not-to-be-said"), "{new}");

    fill(&url).await;
    let opened = says(&url);
    let found = format!("harbormaster {VERSION}: opened the board in database {database} on ");
    assert!(opened.starts_with(&found), "{opened}");
    assert!(opened.ends_with(" (tasks: 1, notes: 2)"), "{opened}");
    assert!(!opened.contains("not-to-be-said"), "{opened}");
    let role = format!("DROP SCHEMA {schema} CASCADE; DROP ROLE {schema}");
    psql(&base, &role);
}

#[test]
fn a_busy_port_makes_no_postgres_tables() {
    let Some(base) = postgres() else { return };
    let schema = format!("hm_start_busy_{}", std::process::id());
    let url = pg_schema(&base, &schema);
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let out = run(&[&url, &busy.local_addr().unwrap().to_string()]);
    assert_eq!(out.status.code(), Some(1));
    let tables = format!("SELECT count(*) FROM pg_tables WHERE schemaname = '{schema}'");
    assert_eq!(psql(&base, &tables), "0");
    psql(&base, &format!("DROP SCHEMA {schema} CASCADE"));
}

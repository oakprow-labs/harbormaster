//! What docs/RUNBOOK.md says about the files of a Turso board: which to copy, and the Turso
//! lines of "Restore", run as they stand but for the folders and `sudo`. Also the requests of
//! "Free a stuck claim" and the messages that a restore refuses with.

use std::path::Path;

use super::*;

const PAGE: &str = include_str!("../../../../docs/RUNBOOK.md");

/// A change to these lines has to be made here too, so the test runs nothing it was not
/// written for.
const RESTORE: &str = r#"   # Turso
   old=/var/lib/harbormaster/old-$(date +%F-%H%M%S)
   sudo -u harbormaster mkdir -m 700 "$old" &&
     sudo -u harbormaster sh -c 'mv /var/lib/harbormaster/crew.db* "$1"/' sh "$old"
   sudo -u harbormaster harbormaster restore /var/backups/harbormaster/NAME.backup turso:///var/lib/harbormaster/crew.db
   ```
"#;

const FILES: [&str; 3] = ["crew.db", "crew.db-wal", "crew.db-log"];

/// Tasks, a claim and notes; then the board as `harbormaster backup` takes it to `file`.
fn write_and_back_up(server: &Server, file: &str) -> Snapshot {
    let mut c = Conn::open(&server.addr);
    for id in ["open", "held"] {
        let reply = c.ask(&json!({"op":"create_task","id":id,"title":"x","created_by":"lead"}));
        assert_eq!(reply["created"], true, "{reply}");
    }
    let claim = json!({"op":"claim_task","id":"held","owner":"ann","expected_version":0});
    assert_eq!(c.ask(&claim)["claimed"], true);
    for i in 0..20 {
        let reply = c.ask(&json!({"op":"insert_note","id":format!("n{i}"),"ts":i,
            "author":"ann","kind":"k","body":"x".repeat(500)}));
        assert_eq!(reply["ok"], true, "{reply}");
    }
    succeeds(&["backup", &server.addr, file]);
    let board = read(file);
    assert_eq!((board.tasks.len(), board.notes.len()), (2, 20));
    board
}

/// SIGTERM, as `systemctl stop` sends it, and exit 0.
fn stop(server: &mut Server) {
    let pid = server.child.id().to_string();
    let sent = Command::new("kill").args(["-TERM", &pid]).status();
    assert!(sent.unwrap().success());
    let since = Instant::now();
    let status = loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            break status;
        }
        assert!(since.elapsed() < Duration::from_secs(60), "it did not stop");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(0), "{status}");
}

/// The files of the board in `dir`, and of nothing else, with what is in them.
fn files(dir: &Path) -> Vec<(&'static str, Vec<u8>)> {
    let read = |name| Some((name, std::fs::read(dir.join(name)).ok()?));
    FILES.into_iter().filter_map(read).collect()
}

/// Without these a copy or a move of the database file alone would do.
fn assert_log_holds_rows(database: &Database) {
    let log = match database.kind {
        "mvcc" => "crew.db-log",
        _ => "crew.db-wal",
    };
    let size = std::fs::metadata(database.dir.0.join(log)).map(|m| m.len());
    assert!(size.is_ok_and(|size| size > 0), "no rows in {log}");
}

fn turso_databases() -> impl Iterator<Item = Database> {
    ["turso", "mvcc"].into_iter().filter_map(Database::new)
}

#[test]
fn after_a_clean_stop_the_database_file_alone_holds_the_board() {
    for database in turso_databases() {
        let backups = Dir::new("backups");
        let mut server = Server::start_without_checkpoints(&database.url);
        let board = write_and_back_up(&server, &backups.file("board.backup"));
        stop(&mut server);

        let copy = Database::new(database.kind).unwrap();
        std::fs::copy(database.file().unwrap(), copy.file().unwrap()).unwrap();
        assert_eq!(copy.board(), board, "{}", database.kind);
    }
}

#[test]
fn after_a_kill_the_database_and_its_logs_copied_together_hold_the_board() {
    for database in turso_databases() {
        let backups = Dir::new("backups");
        let mut server = Server::start_without_checkpoints(&database.url);
        let board = write_and_back_up(&server, &backups.file("board.backup"));
        server.kill9();
        assert_log_holds_rows(&database);

        let copy = Database::new(database.kind).unwrap();
        for (name, content) in files(&database.dir.0) {
            std::fs::write(copy.dir.0.join(name), content).unwrap();
        }
        assert_eq!(copy.board(), board, "{}", database.kind);
    }
}

#[test]
fn the_turso_lines_of_restore_put_the_backup_back_and_keep_each_old_board() {
    assert!(PAGE.contains(RESTORE), "the Turso lines of Restore changed");
    let bin = Path::new(PROGRAM).parent().unwrap().to_owned();
    let path = std::env::var_os("PATH").unwrap();
    let path = std::iter::once(bin).chain(std::env::split_paths(&path));
    let path = std::env::join_paths(path).unwrap();

    for database in turso_databases() {
        let lib = &database.dir.0;
        let backups = Dir::new("backups");
        let file = backups.file("board.backup");
        let mut server = Server::start_without_checkpoints(&database.url);
        let board = without_versions(write_and_back_up(&server, &file));
        server.kill9();

        let mvcc = if database.kind == "mvcc" { "?mvcc" } else { "" };
        let script = RESTORE
            .replace("```", "")
            .replace("sudo -u harbormaster ", "")
            .replace("/var/backups/harbormaster/NAME.backup", &file)
            .replace("/var/lib/harbormaster", lib.to_str().unwrap())
            .replace("/crew.db\n", &format!("/crew.db{mvcc}\n"));
        let mut kept: Vec<std::path::PathBuf> = Vec::new();
        for run in 1..=2 {
            assert_log_holds_rows(&database);
            let old_files = files(lib);
            let out = Command::new("sh")
                .args(["-c", &script])
                .env("PATH", &path)
                .output()
                .unwrap();
            assert!(out.status.success(), "run {run}: {}", said(&out));

            let mut old = database.dir.names();
            old.retain(|name| name.starts_with("old-"));
            assert_eq!(old.len(), run, "{old:?}");
            let new = old.iter().map(|name| lib.join(name));
            let new: Vec<_> = new.filter(|dir| !kept.contains(dir)).collect();
            assert_eq!(files(&new[0]), old_files, "run {run}");
            kept.extend(new);
            assert_eq!(without_versions(database.board()), board, "run {run}");

            if run == 1 {
                // Work after the backup, left in a log, which the next run moves away too.
                let mut server = Server::start_without_checkpoints(&database.url);
                let note = json!({"op":"insert_note","id":"later","ts":99,"author":"ann",
                    "kind":"k","body":"after the backup"});
                assert_eq!(Conn::open(&server.addr).ask(&note)["ok"], true);
                server.kill9();
                // The old folders are named by the second.
                std::thread::sleep(Duration::from_millis(1100));
            }
        }
    }
}

/// The request that a `printf` line of the page sends.
fn request(line: &str) -> &str {
    assert!(PAGE.contains(line), "the page changed: {line}");
    let start = line.find('{').unwrap();
    &line[start..=line.rfind('}').unwrap()]
}

#[test]
fn the_lines_of_free_a_stuck_claim_release_a_claim_with_or_without_a_lease() {
    let list = request(
        r#"printf '{"op":"list_tasks","state":"claimed"}\n' | timeout 2 nc 100.64.0.10 7878"#,
    );
    let release = request(
        r#"printf '{"op":"release_task","id":"TASK","owner":"OWNER","version":VERSION}\n' | timeout 2 nc 100.64.0.10 7878"#,
    );
    let files = Dir::new("claims");
    let file = files.file("board");
    let mut board = Snapshot::default();
    for (id, lease) in [("endless", None), ("leased", Some(now() + 86_400))] {
        let mut task = Task::new(id, "work");
        task.state = "claimed".into();
        task.owner = Some("ann".into());
        task.version = 1;
        task.lease_until = lease;
        board.tasks.push(task);
    }
    write(&file, &board);

    for database in Database::all() {
        succeeds(&["restore", &file, &database.url]);
        let server = Server::start(&database.url);
        let mut c = Conn::open(&server.addr);
        let listed = c.ask(&serde_json::from_str(list).unwrap());
        let claimed = listed["tasks"].as_array().unwrap();
        assert_eq!(claimed.len(), 2, "{listed}");
        assert_eq!(claimed[0]["lease_until"], Value::Null, "{listed}");

        for task in claimed {
            let id = task["id"].as_str().unwrap();
            let free = |version: &Value| -> Value {
                let line = release
                    .replace("TASK", id)
                    .replace("OWNER", task["owner"].as_str().unwrap())
                    .replace("VERSION", &version.to_string());
                serde_json::from_str(&line).unwrap()
            };
            assert_eq!(c.ask(&free(&json!(1))), json!({"released": false}), "{id}");
            let owner = &task["owner"];
            let finish = json!({"op":"finish_task","id":id,"owner":owner,"version":1,
                "outcome":"done"});
            assert_eq!(c.ask(&finish), json!({"finished": false}), "{id}");
            let note = json!({"op":"insert_note_fenced","id":format!("stale-{id}"),"ts":1,
                "author":owner,"kind":"k","body":"x","task":id,"owner":owner,"version":1});
            assert_eq!(c.ask(&note), json!({"written": false}), "{id}");
            let reply = c.ask(&free(&task["version"]));
            assert_eq!(reply, json!({"released": true}), "{}: {id}", database.kind);
            let after = c.ask(&json!({"op":"get_task","id":id}));
            assert_eq!(after["task"]["state"], "open", "{after}");
            let claim = json!({"op":"claim_task","id":id,"owner":"bob",
                "expected_version":after["task"]["version"]});
            assert_eq!(c.ask(&claim)["claimed"], true, "{id}");
        }
    }
}

/// The messages that "What it refuses, and what to do" quotes, in the order of its rows.
const REFUSALS: [&str; 11] = [
    "the backup is cut off",
    "the backup is damaged",
    "line endings were changed to CRLF",
    "the backup has schema ...; use a newer one",
    "the database is not empty",
    "another harbormaster server is using this database",
    "Locking error",
    "... is left from another database",
    "... is an empty file and not a database",
    "another restore into ... is running",
    "... is whole, but its directory could not be synced",
];

/// `said` holds what the page quotes, whose `...` stands for any text.
fn assert_says(said: &str, quoted: &str) {
    for part in quoted.split("...") {
        assert!(said.contains(part), "the page quotes {quoted:?}: {said}");
    }
}

#[test]
fn restore_refuses_with_the_words_that_the_runbook_quotes() {
    let (_, table) = PAGE.split_once("| Message | What to do |").unwrap();
    let rows = table
        .lines()
        .skip(2)
        .take_while(|line| line.starts_with('|'));
    let messages = rows.map(|row| row.split('|').nth(1).unwrap());
    let quoted: Vec<_> = messages
        .flat_map(|cell| cell.split('"').skip(1).step_by(2))
        .collect();
    assert_eq!(quoted, REFUSALS, "the table of refusals changed");
    let [
        cut,
        damaged,
        crlf,
        schema,
        full,
        pg_used,
        turso_used,
        left,
        empty,
        running,
        unsynced,
    ] = REFUSALS;

    let files = Dir::new("refusals");
    let file = files.file("board");
    write(&file, &large_board(1));
    let good = std::fs::read_to_string(&file).unwrap();
    let number = format!("\"schema\":{}", crewlog::SCHEMA_NUMBER);
    let bad = files.file("bad");
    for (text, quoted) in [
        (good[..good.len() - 1].to_owned(), cut),
        (good.replacen('x', "y", 1), damaged),
        (good.replace('\n', "\r\n"), crlf),
        (good.replacen(&number, "\"schema\":99", 1), schema),
    ] {
        std::fs::write(&bad, text).unwrap();
        assert_says(&fails(&["restore", &bad, "turso://:memory:"]), quoted);
    }

    for database in Database::all() {
        let server = Server::start(&database.url);
        let used = match database.kind {
            "postgres" => pg_used,
            _ => turso_used,
        };
        assert_says(&fails(&["restore", &file, &database.url]), used);
        drop(server);
        succeeds(&["restore", &file, &database.url]);
        assert_says(&fails(&["restore", &file, &database.url]), full);
    }

    let dir = Dir::new("refused");
    let url = format!("turso://{}", dir.file("crew.db"));
    std::fs::write(dir.file("crew.db-wal"), "old").unwrap();
    assert_says(&fails(&["restore", &file, &url]), left);
    std::fs::remove_file(dir.file("crew.db-wal")).unwrap();
    std::fs::write(dir.file("crew.db"), "").unwrap();
    assert_says(&fails(&["restore", &file, &url]), empty);
    std::fs::remove_file(dir.file("crew.db")).unwrap();
    std::fs::create_dir(dir.file("crew.db.restoring")).unwrap();
    let lock = std::fs::File::create(dir.file("crew.db.restoring/lock")).unwrap();
    lock.lock().unwrap();
    assert_says(&fails(&["restore", &file, &url]), running);
    drop(lock);

    let dir = Dir::new("unsynced");
    let Some(_unreadable) = Unreadable::new(&dir) else {
        return;
    };
    let url = format!("turso://{}", dir.file("crew.db"));
    assert_says(&fails(&["restore", &file, &url]), unsynced);
}

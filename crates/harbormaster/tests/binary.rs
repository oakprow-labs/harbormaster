mod hang;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as AsyncReader};
use tokio::net::TcpStream;

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The line `listening on ADDRESS`, or what came instead of it if the server ended.
fn listening_line(stderr: &mut impl BufRead) -> String {
    let mut line = String::new();
    loop {
        let mut next = String::new();
        if stderr.read_line(&mut next).unwrap() == 0 {
            return line;
        }
        line = next;
        if line.starts_with("harbormaster listening on ") {
            return line;
        }
    }
}

fn wal_size(db: &str) -> u64 {
    std::fs::metadata(format!("{db}-wal"))
        .map(|m| m.len())
        .unwrap_or(0)
}

/// A connection that gives up on a server that takes or says nothing for a minute.
struct Client {
    writer: std::net::TcpStream,
    reader: BufReader<std::net::TcpStream>,
}

impl Client {
    fn connect(addr: &str) -> Self {
        let writer = std::net::TcpStream::connect(addr).unwrap();
        let limit = Some(Duration::from_secs(60));
        writer.set_read_timeout(limit).unwrap();
        writer.set_write_timeout(limit).unwrap();
        let reader = BufReader::new(writer.try_clone().unwrap());
        Self { writer, reader }
    }

    fn ask(&mut self, request: &str) -> serde_json::Value {
        writeln!(self.writer, "{request}").unwrap();
        let mut reply = String::new();
        self.reader.read_line(&mut reply).unwrap();
        serde_json::from_str(&reply).unwrap()
    }
}

mod shutdown {
    use std::io::Read;

    use crewlog::{Store, connect};
    use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
    use tokio::time::timeout;

    use super::*;

    type Lines = AsyncReader<OwnedReadHalf>;

    struct Running {
        server: Server,
        /// `None` if the caller of `spawn` sent the error output elsewhere.
        stderr: Option<BufReader<std::process::ChildStderr>>,
        addr: String,
        path: String,
        #[cfg(windows)]
        keys: Keys,
    }

    /// A PowerShell that has the console functions loaded before the server
    /// starts, so that a key follows within milliseconds of being asked for.
    /// Only Ctrl+Break can be aimed at one process group. Ctrl+C reaches every
    /// process on a console, so for it the server needs a console of its own.
    #[cfg(windows)]
    struct Keys {
        _helper: Server,
        stdin: std::process::ChildStdin,
        stdout: BufReader<std::process::ChildStdout>,
    }

    #[cfg(windows)]
    impl Keys {
        /// Group 0 is every process on the console, so Ctrl+C is sent only after
        /// the helper has left the console of the test run for the server's.
        const SCRIPT: &str = r#"
$kernel = Add-Type -Name Kernel -Namespace Harbormaster -PassThru -MemberDefinition @'
[DllImport("kernel32.dll")] public static extern bool GenerateConsoleCtrlEvent(uint type, uint group);
[DllImport("kernel32.dll")] public static extern bool FreeConsole();
[DllImport("kernel32.dll")] public static extern bool AttachConsole(uint process);
[DllImport("kernel32.dll")] public static extern bool SetConsoleCtrlHandler(IntPtr handler, bool ignore);
'@
[Console]::Out.WriteLine('ready')
while ($line = [Console]::In.ReadLine()) {
    $key, $id = $line.Split(' ')
    if ($key -eq 'break') {
        $sent = $kernel::GenerateConsoleCtrlEvent(1, [uint32]$id)
    } else {
        [void]$kernel::FreeConsole()
        $sent = $kernel::AttachConsole([uint32]$id) -and
            $kernel::SetConsoleCtrlHandler([IntPtr]::Zero, $true) -and
            $kernel::GenerateConsoleCtrlEvent(0, 0)
    }
    if (-not $sent) { exit 1 }
    [Console]::Out.WriteLine('sent')
}
"#;

        fn ready(path: &str) -> Self {
            let script = format!("{path}.ps1");
            std::fs::write(&script, Self::SCRIPT).unwrap();
            let mut child = Command::new("powershell")
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&script)
                // PowerShell 7, the default shell in CI, puts its own modules first
                // here, and Windows PowerShell cannot load Add-Type from them.
                .env_remove("PSModulePath")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let stdin = child.stdin.take().unwrap();
            let mut stdout = BufReader::new(child.stdout.take().unwrap());
            let helper = Server(child);
            let mut line = String::new();
            stdout.read_line(&mut line).unwrap();
            let _ = std::fs::remove_file(&script);
            assert_eq!(line.trim(), "ready");
            Self {
                _helper: helper,
                stdin,
                stdout,
            }
        }

        fn press(&mut self, key: &str, server: u32) {
            use std::io::Write;

            writeln!(self.stdin, "{key} {server}").unwrap();
            let mut line = String::new();
            self.stdout.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "sent", "{key} was not sent");
        }
    }

    impl Running {
        fn start(name: &str) -> Self {
            let path = Self::database(name);
            let command = Self::command(&format!("turso://{path}"));
            Self::spawn(path, command).listening()
        }

        fn database(name: &str) -> String {
            let path =
                std::env::temp_dir().join(format!("harbormaster-{name}-{}.db", std::process::id()));
            path.to_str().unwrap().to_owned()
        }

        fn command(url: &str) -> Command {
            let mut command = Command::new(env!("CARGO_BIN_EXE_harbormaster"));
            command
                .args([url, "127.0.0.1:0"])
                .env("HARBORMASTER_CHECKPOINT_SECS", "3600")
                .stderr(Stdio::piped());
            // Its own process group (CREATE_NEW_PROCESS_GROUP), so that
            // Ctrl+Break reaches the server and not the test.
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut command, 0x200);
            command
        }

        fn spawn(path: String, mut command: Command) -> Self {
            #[cfg(windows)]
            let keys = Keys::ready(&path);
            let mut child = command.spawn().unwrap();
            Self {
                stderr: child.stderr.take().map(BufReader::new),
                server: Server(child),
                addr: String::new(),
                path,
                #[cfg(windows)]
                keys,
            }
        }

        fn listening(mut self) -> Self {
            let line = listening_line(self.stderr.as_mut().unwrap());
            self.addr = line.trim().rsplit(' ').next().unwrap().to_owned();
            self
        }

        async fn connect(&self) -> (Lines, OwnedWriteHalf) {
            let (r, w) = TcpStream::connect(&self.addr).await.unwrap().into_split();
            (AsyncReader::new(r), w)
        }

        #[cfg(unix)]
        fn signal(&self, signal: &str) {
            let sent = Command::new("kill")
                .args([signal, &self.server.0.id().to_string()])
                .status()
                .unwrap();
            assert!(sent.success());
        }

        /// SIGTERM on Unix, Ctrl+Break on Windows.
        fn ask_to_stop(&mut self) {
            #[cfg(unix)]
            self.signal("-TERM");
            #[cfg(windows)]
            self.keys.press("break", self.server.0.id());
        }

        /// Returns what the server printed after it began to listen.
        async fn assert_clean_exit(&mut self) -> String {
            let mut waited = 0;
            let status = loop {
                if let Some(status) = self.server.0.try_wait().unwrap() {
                    break status;
                }
                if waited == 600 {
                    let threads = hang::report(self.server.0.id());
                    let _ = self.server.0.kill();
                    let mut log = String::new();
                    if let Some(stderr) = &mut self.stderr {
                        let _ = stderr.read_to_string(&mut log);
                    }
                    panic!(
                        "the server at {:?} did not exit. It said since: {log}\n{threads}",
                        self.addr
                    );
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                waited += 1;
            };
            let mut log = String::new();
            if let Some(stderr) = &mut self.stderr {
                stderr.read_to_string(&mut log).unwrap();
            }
            assert_eq!(status.code(), Some(0), "{status}: {log}");
            log
        }

        fn remove(&self) {
            remove_database(&self.path);
        }
    }

    fn remove_database(path: &str) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{path}{suffix}"));
        }
        // The log of an MVCC board.
        let _ = std::fs::remove_file(std::path::Path::new(path).with_extension("db-log"));
    }

    /// Removes a database also when the test fails. Declare it before the server, so that
    /// the server is gone first.
    #[cfg(unix)]
    struct Cleanup(String);

    #[cfg(unix)]
    impl Drop for Cleanup {
        fn drop(&mut self) {
            remove_database(&self.0);
        }
    }

    /// Starts a server that nobody can hear, so that it cannot say which port it took, at a
    /// port on which nothing listens. `None` if it could not have that port.
    #[cfg(unix)]
    async fn start_unheard(path: &str, attempt: u32) -> Option<Running> {
        use std::os::fd::OwnedFd;
        use std::os::unix::net::UnixStream;

        // Below the ports that the system hands out, so no other test's server or client gets
        // it meanwhile. Looked at without binding it: a program that another test is just
        // starting would keep a copy of that listener, which holds the port and resets whoever
        // connects.
        let port = 20_000 + (std::process::id() * 5 + attempt) % 10_000;
        let addr = format!("127.0.0.1:{port}");
        if std::net::TcpStream::connect(&addr).is_ok() {
            return None;
        }
        let (log, reader) = UnixStream::pair().unwrap();
        drop(reader);
        let mut command = Command::new(env!("CARGO_BIN_EXE_harbormaster"));
        command
            .args([&format!("turso://{path}"), &addr])
            .env("HARBORMASTER_CHECKPOINT_SECS", "3600")
            .stderr(Stdio::from(OwnedFd::from(log)));
        let mut running = Running::spawn(path.to_owned(), command);
        running.addr = addr;
        for _ in 0..500 {
            let exited = running.server.0.try_wait().unwrap();
            if let Some(status) = exited {
                // Status 1 is a failed start, such as a port in use.
                assert_eq!(status.code(), Some(1), "{status}");
                return None;
            }
            if TcpStream::connect(&running.addr).await.is_ok() {
                return Some(running);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the server did not listen");
    }

    /// A log collector that died before the server began to listen must not stop it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_whose_log_pipe_is_closed_still_starts_and_stops_cleanly() {
        let path = Running::database("nolog");
        let _cleanup = Cleanup(path.clone());
        let mut started = None;
        for attempt in 0..5 {
            started = start_unheard(&path, attempt).await;
            if started.is_some() {
                break;
            }
        }
        let mut running = started.expect("the server exited before it listened");

        let (mut reader, mut writer) = running.connect().await;
        writer
            .write_all(b"{\"op\":\"count_notes\"}\n")
            .await
            .unwrap();
        let mut reply = String::new();
        let read = timeout(Duration::from_secs(5), reader.read_line(&mut reply)).await;
        read.expect("no reply").unwrap();
        assert_eq!(reply, "{\"count\":0}\n");
        drop((reader, writer));

        running.ask_to_stop();
        running.assert_clean_exit().await;
    }

    async fn insert(
        reader: &mut Lines,
        writer: &mut OwnedWriteHalf,
        id: &str,
    ) -> Option<serde_json::Value> {
        let req = json!({"op":"insert_note","id":id,"ts":1,"author":"a","kind":"k","body":"w".repeat(300)});
        writer.write_all(format!("{req}\n").as_bytes()).await.ok()?;
        let mut reply = String::new();
        reader.read_line(&mut reply).await.ok()?;
        serde_json::from_str(&reply).ok()
    }

    async fn checkpoints_and_exits_on(mut running: Running, stop: fn(&mut Running)) {
        let (mut reader, mut writer) = running.connect().await;
        for i in 0..20 {
            let reply = insert(&mut reader, &mut writer, &format!("n{i}")).await;
            assert_eq!(reply, Some(json!({"ok": true})));
        }
        assert!(wal_size(&running.path) > 0);

        stop(&mut running);

        let log = running.assert_clean_exit().await;
        assert!(!log.contains("still open"), "waited for nothing: {log}");
        assert_eq!(wal_size(&running.path), 0);
        let mut rest = String::new();
        let closed = timeout(Duration::from_secs(5), reader.read_line(&mut rest)).await;
        assert_eq!(closed.unwrap().unwrap(), 0);
        running.remove();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sigterm_checkpoints_once_and_exits_cleanly() {
        checkpoints_and_exits_on(Running::start("term"), Running::ask_to_stop).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sigint_checkpoints_once_and_exits_cleanly() {
        checkpoints_and_exits_on(Running::start("int"), |running| running.signal("-INT")).await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn ctrl_break_checkpoints_once_and_exits_cleanly() {
        checkpoints_and_exits_on(Running::start("break"), Running::ask_to_stop).await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn ctrl_c_checkpoints_once_and_exits_cleanly() {
        let path = Running::database("ctrl-c");
        let mut command = Running::command(&format!("turso://{path}"));
        // CREATE_NEW_CONSOLE, instead of the group that Ctrl+C would not reach.
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x10);
        let running = Running::spawn(path, command).listening();
        checkpoints_and_exits_on(running, |running| {
            running.keys.press("c", running.server.0.id());
        })
        .await;
    }

    #[tokio::test]
    async fn a_stop_checkpoints_an_mvcc_board() {
        let path = Running::database("stop-mvcc");
        let log = std::path::Path::new(&path).with_extension("db-log");
        let log_size = || std::fs::metadata(&log).map_or(0, |m| m.len());
        let command = Running::command(&format!("turso://{path}?mvcc"));
        let mut running = Running::spawn(path, command).listening();
        let (mut reader, mut writer) = running.connect().await;
        let reply = insert(&mut reader, &mut writer, "n").await;
        assert_eq!(reply, Some(json!({"ok": true})));
        assert!(log_size() > 0, "nothing is left to checkpoint");

        running.ask_to_stop();

        running.assert_clean_exit().await;
        assert_eq!(log_size(), 0);
        running.remove();
    }

    #[tokio::test]
    async fn a_stop_sent_as_soon_as_it_listens_exits_cleanly() {
        let mut running = Running::start("at-once");
        running.ask_to_stop();
        running.assert_clean_exit().await;
        running.remove();
    }

    /// The database is a listener that never answers, so the server is still
    /// starting when the stop comes.
    #[tokio::test]
    async fn a_stop_while_it_starts_exits_cleanly() {
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("postgres://nobody@{}/crew", silent.local_addr().unwrap());
        let mut running = Running::spawn(Running::database("starting"), Running::command(&url));
        let accepted = timeout(Duration::from_secs(20), silent.accept()).await;
        let _open = accepted.expect("the server must connect").unwrap();
        running.ask_to_stop();
        running.assert_clean_exit().await;
    }

    /// A write lease on the file holds up whoever opens it, for up to 45 seconds,
    /// so the server is in the middle of opening its database when the stop comes.
    /// One worker thread, as on a machine with one CPU, leaves none to spare.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_stop_while_a_turso_file_opens_does_not_wait_for_it() {
        const LEASE: &str = r#"
import fcntl, os, signal, sys
fd = os.open(sys.argv[1], os.O_RDWR | os.O_CREAT)
signal.signal(signal.SIGIO, lambda *_: os.write(1, b"wanted\n"))
fcntl.fcntl(fd, fcntl.F_SETLEASE, fcntl.F_WRLCK)
os.write(1, b"held\n")
while True:
    signal.pause()
"#;
        let path = Running::database("opening");
        let mut child = Command::new("python3")
            .args(["-c", LEASE, &path])
            .stdout(Stdio::piped())
            .spawn()
            .expect("this test needs python3");
        let mut lease = BufReader::new(child.stdout.take().unwrap()).lines();
        let _holder = Server(child);
        assert_eq!(lease.next().unwrap().unwrap(), "held");

        let mut command = Running::command(&format!("turso://{path}"));
        command.env("TOKIO_WORKER_THREADS", "1");
        let mut running = Running::spawn(path, command);
        assert_eq!(lease.next().unwrap().unwrap(), "wanted");
        running.ask_to_stop();

        timeout(Duration::from_secs(10), running.assert_clean_exit())
            .await
            .expect("the stop must not wait for the file");
        running.remove();
    }

    /// A client that does not read its replies keeps the server draining
    /// while the second stop arrives.
    #[tokio::test]
    async fn a_second_stop_while_draining_is_ignored() {
        let mut running = Running::start("twice");
        let (mut reader, mut writer) = running.connect().await;
        let note = json!({"op":"insert_note","id":"n","ts":1,"author":"a","kind":"k","body":"w".repeat(512 * 1024)});
        writer
            .write_all(format!("{note}\n").as_bytes())
            .await
            .unwrap();
        let mut reply = String::new();
        reader.read_line(&mut reply).await.unwrap();
        assert_eq!(reply.trim(), r#"{"ok":true}"#);
        let get = format!("{}\n", json!({"op":"get_note","id":"n"}));
        writer.write_all(get.repeat(64).as_bytes()).await.unwrap();
        // Let the replies fill the socket buffers, so that the server waits in a write.
        tokio::time::sleep(Duration::from_secs(1)).await;

        running.ask_to_stop();
        timeout(Duration::from_secs(8), async {
            while TcpStream::connect(&running.addr).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the server must stop accepting");
        let exited = running.server.0.try_wait().unwrap();
        assert!(exited.is_none(), "nothing was left to drain: {exited:?}");
        running.ask_to_stop();
        drop((reader, writer));

        running.assert_clean_exit().await;
        assert_eq!(wal_size(&running.path), 0);
        running.remove();
    }

    /// docs/USAGE.md, "Run the server": a connection still busy after 10 seconds is abandoned,
    /// and the server still checkpoints once and exits 0.
    #[tokio::test]
    async fn a_stop_that_gives_up_on_a_client_still_checkpoints() {
        let mut running = Running::start("abandon");
        let mut client = Client::connect(&running.addr);
        let mut note = json!({"op":"insert_note","id":"","ts":1,"author":"a","kind":"k","body":"w".repeat(1_000_000)});
        for i in 0..20 {
            note["id"] = format!("n{i}").into();
            assert_eq!(client.ask(&note.to_string()), json!({"ok": true}));
        }
        // A write that the log still holds, whatever Turso has checkpointed by itself.
        note["id"] = "last".into();
        note["body"] = "".into();
        assert_eq!(client.ask(&note.to_string()), json!({"ok": true}));
        assert!(wal_size(&running.path) > 0, "nothing is left to checkpoint");
        // One reply that the socket buffers cannot take, so the server is still writing it.
        let mut stuck = Client::connect(&running.addr);
        writeln!(stuck.writer, r#"{{"op":"search_notes","keyword":"w"}}"#).unwrap();
        stuck.reader.read_exact(&mut [0]).unwrap();

        running.ask_to_stop();

        let log = running.assert_clean_exit().await;
        let abandoned = "connections still open after 10s, stopping anyway";
        assert!(log.contains(abandoned), "{log}");
        assert_eq!(wal_size(&running.path), 0);
        running.remove();
    }

    #[tokio::test]
    async fn every_acknowledged_write_survives_a_shutdown_under_load() {
        let mut running = Running::start("load");
        let (acked, mut acks) = tokio::sync::mpsc::unbounded_channel();
        let mut clients = Vec::new();
        for c in 0..16 {
            let (mut reader, mut writer) = running.connect().await;
            let acked = acked.clone();
            clients.push(tokio::spawn(async move {
                for i in 0.. {
                    let id = format!("c{c}-{i}");
                    match insert(&mut reader, &mut writer, &id).await {
                        Some(reply) => assert_eq!(reply, json!({"ok": true})),
                        None => return,
                    }
                    acked.send(id).unwrap();
                }
            }));
        }
        drop(acked);
        let mut ids = Vec::new();
        while ids.len() < 200 {
            ids.push(acks.recv().await.unwrap());
        }

        running.ask_to_stop();

        running.assert_clean_exit().await;
        for client in clients {
            client.await.unwrap();
        }
        while let Some(id) = acks.recv().await {
            ids.push(id);
        }
        assert_eq!(wal_size(&running.path), 0);
        let db = connect(&format!("turso://{}", running.path)).await.unwrap();
        for id in ids {
            assert!(db.get_note(&id).await.unwrap().is_some(), "lost {id}");
        }
        running.remove();
    }
}

#[test]
fn a_second_server_on_one_turso_file_is_refused() {
    let path = std::env::temp_dir().join(format!("harbormaster-two-{}.db", std::process::id()));
    let p = path.to_str().unwrap().to_owned();
    let start = || {
        let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
            .args([&format!("turso://{p}"), "127.0.0.1:0"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let line = listening_line(&mut stderr);
        (Server(child), line, stderr)
    };

    let (first, said, _first_log) = start();
    assert!(said.contains("listening"), "{said}");
    let (mut second, said, _second_log) = start();
    assert!(said.contains("locked by another process"), "{said}");
    assert_eq!(second.0.wait().unwrap().code(), Some(1), "{said}");

    drop(first);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{p}{suffix}"));
    }
}

#[tokio::test]
async fn the_server_checkpoints_its_turso_wal_on_a_schedule() {
    let path = std::env::temp_dir().join(format!("harbormaster-bin-{}.db", std::process::id()));
    let p = path.to_str().unwrap().to_owned();
    let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
        .args([&format!("turso://{p}"), "127.0.0.1:0"])
        .env("HARBORMASTER_CHECKPOINT_SECS", "1")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let _guard = Server(child);
    let line = listening_line(&mut stderr);
    let addr = line.trim().rsplit(' ').next().unwrap().to_owned();

    let (r, mut w) = TcpStream::connect(&addr).await.unwrap().into_split();
    let mut reader = AsyncReader::new(r);
    for i in 0..300 {
        let req = json!({"op":"insert_note","id":format!("n{i}"),"ts":i,"author":"a","kind":"k","body":"w".repeat(300)});
        w.write_all(format!("{req}\n").as_bytes()).await.unwrap();
        let mut reply = String::new();
        reader.read_line(&mut reply).await.unwrap();
    }
    let mut waited = 0;
    while wal_size(&p) != 0 && waited < 100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        waited += 1;
    }
    assert_eq!(wal_size(&p), 0, "the server should have emptied the WAL");
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{p}{suffix}"));
    }
    let _ = std::fs::remove_file(std::path::Path::new(&p).with_extension("db-log"));
}

/// docs/USAGE.md, "Run the server": writes alone do not make the log grow for long, as Turso
/// also checkpoints on its own when it reaches about 4 MB. The schedule is set out of reach.
#[test]
fn writes_alone_do_not_grow_the_log_for_long() {
    for mode in ["", "?mvcc"] {
        let name = format!("harbormaster-grow-{}-{}", std::process::id(), mode.len());
        let path = std::env::temp_dir().join(format!("{name}.db"));
        let p = path.to_str().unwrap().to_owned();
        let log = if mode.is_empty() {
            format!("{p}-wal").into()
        } else {
            path.with_extension("db-log")
        };
        let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
            .args([&format!("turso://{p}{mode}"), "127.0.0.1:0"])
            .env("HARBORMASTER_CHECKPOINT_SECS", "3600")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let server = Server(child);
        let line = listening_line(&mut stderr);
        assert!(line.contains("listening"), "{line}");
        let mut client = Client::connect(line.trim().rsplit(' ').next().unwrap());

        let body = "x".repeat(512 << 10);
        let mut peak = 0;
        // 16 MiB of notes: twice the limit.
        for i in 0..32 {
            let req = json!({"op":"insert_note","id":format!("n{i}"),"ts":i,"author":"a","kind":"k","body":body});
            assert_eq!(client.ask(&req.to_string()), json!({"ok": true}));
            let size = std::fs::metadata(&log).map_or(0, |m| m.len());
            assert!(size <= 8 << 20, "{mode}: {size} bytes after note {i}");
            peak = peak.max(size);
        }
        // Otherwise the file that was looked at is not the log.
        assert!(peak > 1 << 20, "{mode}: the log only reached {peak} bytes");

        drop(server);
        for suffix in ["db", "db-wal", "db-shm", "db-log"] {
            let _ = std::fs::remove_file(path.with_extension(suffix));
        }
    }
}

#[cfg(target_os = "linux")]
fn peak_memory_kib(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:"));
    line.unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

/// The server keeps at most 1 MiB of a request line (`read_line` in `server.rs`), and
/// SECURITY.md counts memory far beyond the size of a request as in scope. Only Linux tells
/// the peak memory of a process this way.
#[cfg(target_os = "linux")]
#[test]
fn a_very_long_request_line_is_not_kept_in_memory() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
        .args(["turso://:memory:", "127.0.0.1:0"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let _guard = Server(child);
    let line = listening_line(&mut stderr);
    assert!(line.contains("listening"), "{line}");
    let mut client = Client::connect(line.trim().rsplit(' ').next().unwrap());
    let count = r#"{"op":"count_notes"}"#;
    assert_eq!(client.ask(count), json!({"count": 0}));

    let before = peak_memory_kib(pid);
    let chunk = [b'a'; 64 << 10];
    for _ in 0..1024 {
        client.writer.write_all(&chunk).unwrap();
    }
    let error = client.ask("");
    let said = error["error"].as_str().unwrap();
    assert!(said.contains("line too long"), "{error}");
    assert_eq!(client.ask(count), json!({"count": 0}));
    let grown = peak_memory_kib(pid).saturating_sub(before);
    // Half of the 64 MiB that were sent.
    assert!(grown < 32 << 10, "the peak grew by {grown} KiB");
}

/// SECURITY.md counts memory far beyond the size of a request as in scope. The server reads
/// the next request of a connection once it has written the reply, so a client that reads no
/// reply has it hold about one.
#[cfg(target_os = "linux")]
#[test]
fn replies_that_are_not_read_are_not_kept_in_memory() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_harbormaster"))
        .args(["turso://:memory:", "127.0.0.1:0"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let _guard = Server(child);
    let line = listening_line(&mut stderr);
    assert!(line.contains("listening"), "{line}");
    let addr = line.trim().rsplit(' ').next().unwrap();
    let mut client = Client::connect(addr);
    let note = json!({"op":"insert_note","id":"n","ts":1,"author":"a","kind":"k","body":"w".repeat(100_000)});
    assert_eq!(client.ask(&note.to_string()), json!({"ok": true}));
    let get = r#"{"op":"get_note","id":"n"}"#;
    let reply = client.ask(get);
    assert_eq!(reply["note"]["body"].as_str().map(str::len), Some(100_000));

    let before = peak_memory_kib(pid);
    // 200 MB of replies, none of which is read.
    let requests = format!("{get}\n").repeat(2000);
    client.writer.write_all(requests.as_bytes()).unwrap();
    let mut peak = before;
    let mut risen = std::time::Instant::now();
    // Until the server has stopped making replies.
    while risen.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(50));
        let now = peak_memory_kib(pid);
        if now > peak {
            (peak, risen) = (now, std::time::Instant::now());
        }
        let grown = peak - before;
        assert!(grown < 64 << 10, "the peak grew by {grown} KiB");
    }
    let count = Client::connect(addr).ask(r#"{"op":"count_notes"}"#);
    assert_eq!(count, json!({"count": 1}));
}

/// The commands under "Start the server" in docs/WINDOWS.md, with any free port and the
/// data folder in one whose name has a space and a letter outside ASCII.
#[cfg(windows)]
#[test]
fn the_start_commands_in_the_windows_page_start_a_server() {
    struct Tree(Child);
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = Command::new("taskkill")
                .args(["/T", "/F", "/PID", &self.0.id().to_string()])
                .status();
            let _ = self.0.wait();
        }
    }

    let page = include_str!("../../../docs/WINDOWS.md");
    let (_, section) = page.split_once("\n## Start the server\n").unwrap();
    let (_, rest) = section.split_once("```powershell\n").unwrap();
    let (commands, _) = rest.split_once("```").unwrap();
    let any_port = commands.replace(" 127.0.0.1:7878", " 127.0.0.1:0");
    assert_ne!(any_port, commands);

    let folder = std::env::temp_dir().join(format!("harbormaster zo\u{eb} {}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let script = folder.join("start.ps1");
    let data = "$env:LOCALAPPDATA = $env:HARBORMASTER_TEST_FOLDER\n";
    std::fs::write(&script, format!("{data}{any_port}")).unwrap();
    let bin = std::path::Path::new(env!("CARGO_BIN_EXE_harbormaster"));
    let old_path = std::env::var_os("PATH").unwrap();
    let dirs = std::iter::once(bin.parent().unwrap().to_owned());
    let path = std::env::join_paths(dirs.chain(std::env::split_paths(&old_path))).unwrap();
    let mut child = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .env("PATH", path)
        .env("HARBORMASTER_TEST_FOLDER", &folder)
        .env_remove("PSModulePath")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let running = Tree(child);

    let mut said = String::new();
    while !said.contains("listening on 127.0.0.1:") {
        assert_ne!(stderr.read_line(&mut said).unwrap(), 0, "{said}");
    }
    assert!(folder.join("harbormaster").join("crew.db").is_file());

    drop(running);
    let _ = std::fs::remove_dir_all(&folder);
}

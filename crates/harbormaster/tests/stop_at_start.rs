//! A stop signal that comes while the server sets up its signal handlers is acted on
//! (ADR 0077). The scripts make that moment certain, so no test here depends on timing.
#![cfg(unix)]

mod hang;

use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const SERVER: &str = env!("CARGO_BIN_EXE_harbormaster");
const LIMIT: Duration = Duration::from_secs(30);
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

/// Becomes the server, with the signal blocked and already waiting.
const WAITING: &str = r#"
import os, signal, sys
number = int(sys.argv[1])
signal.pthread_sigmask(signal.SIG_BLOCK, [number])
os.kill(os.getpid(), number)
print(os.getpid(), flush=True)
os.execv(sys.argv[2], sys.argv[2:])
"#;

/// Starts the server, holds it right after the system call that installs its handler for
/// the signal, sends the signal, and lets it go on. Exits with the server's exit code.
#[cfg(target_os = "linux")]
const WHILE_INSTALLING: &str = r#"
import ctypes, os, platform, signal, struct, sys, time
TRACEME, DETACH, SYSCALL, SETOPTIONS, GET_SYSCALL_INFO = 0, 17, 24, 0x4200, 0x420E
MARK_SYSCALLS, KILL_WITH_TRACER = 1, 0x100000
PR_SET_PDEATHSIG = 1
RT_SIGACTION = {"x86_64": 13, "aarch64": 134}[platform.machine()]
number = int(sys.argv[1])
libc = ctypes.CDLL(None, use_errno=True)
libc.ptrace.restype = ctypes.c_long
libc.ptrace.argtypes = [ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p]

def ptrace(request, pid, addr=None, data=None):
    if libc.ptrace(request, pid, addr, data) == -1:
        sys.exit(f"ptrace {request:#x}: {os.strerror(ctypes.get_errno())}")

pid = os.fork()
if pid == 0:
    libc.prctl(PR_SET_PDEATHSIG, signal.SIGKILL)
    ptrace(TRACEME, 0)
    os.execv(sys.argv[2], sys.argv[2:])
print(pid, flush=True)

def next_stop():
    _, status = os.waitpid(pid, 0)
    if not os.WIFSTOPPED(status):
        sys.exit(f"the server ended before it installed a handler: {status:#x}")
    return os.WSTOPSIG(status)

next_stop()
ptrace(SETOPTIONS, pid, None, MARK_SYSCALLS | KILL_WITH_TRACER)
info = ctypes.create_string_buffer(88)
installing = False
forward = 0
while True:
    ptrace(SYSCALL, pid, None, forward)
    stop = next_stop()
    if stop != signal.SIGTRAP | 0x80:
        forward = stop
        continue
    forward = 0
    if installing:
        break
    ptrace(GET_SYSCALL_INFO, pid, len(info), info)
    entry = info.raw[0] == 1
    call, which, action = struct.unpack_from("=3Q", info.raw, 24)
    installing = entry and call == RT_SIGACTION and which == number and action != 0
os.kill(pid, number)
# This thread is still held. If any other takes the signal, let it do so now.
time.sleep(0.3)
ptrace(DETACH, pid)
_, status = os.waitpid(pid, 0)
sys.exit(os.waitstatus_to_exitcode(status) & 0xFF)
"#;

struct Started {
    child: Child,
    server: u32,
}

impl Started {
    fn by(script: &str, signal: i32, folder: &Folder) -> Self {
        let mut child = Command::new("python3")
            .args(["-c", script, &signal.to_string(), SERVER])
            .args([&folder.url(), "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("this test needs python3");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let server = line.trim().parse().unwrap();
        Self { child, server }
    }

    fn assert_clean_exit(mut self) {
        let status = exit(&mut self.child);
        let hang = status.is_none().then(|| hang::report(self.server));
        let _ = self.child.kill();
        let mut log = String::new();
        let mut stderr = self.child.stderr.take().unwrap();
        stderr.read_to_string(&mut log).unwrap();
        if let Some(threads) = hang {
            panic!("the server did not exit in {LIMIT:?}. It said: {log}\n{threads}");
        }
        assert_eq!(status.unwrap().code(), Some(0), "{status:?}: {log}");
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn exit(child: &mut Child) -> Option<ExitStatus> {
    let began = Instant::now();
    while began.elapsed() < LIMIT {
        let status = child.try_wait().unwrap();
        if status.is_some() {
            return status;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let folder =
            std::env::temp_dir().join(format!("harbormaster-stop-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn url(&self) -> String {
        format!("turso://{}", self.0.join("crew.db").display())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_sigterm_while_its_handler_is_installed_stops_the_server() {
    let folder = Folder::new("term");
    Started::by(WHILE_INSTALLING, SIGTERM, &folder).assert_clean_exit();
}

#[cfg(target_os = "linux")]
#[test]
fn a_sigint_while_its_handler_is_installed_stops_the_server() {
    let folder = Folder::new("int");
    Started::by(WHILE_INSTALLING, SIGINT, &folder).assert_clean_exit();
}

/// A parent can leave the signals blocked. The server takes them all the same.
#[test]
fn a_signal_that_waits_since_before_the_start_stops_the_server() {
    for signal in [SIGINT, SIGTERM] {
        let folder = Folder::new("waiting");
        Started::by(WAITING, signal, &folder).assert_clean_exit();
    }
}

/// Only the server handles the signals. They end a backup as they end any other program.
#[test]
fn a_signal_still_ends_a_backup() {
    for signal in [SIGINT, SIGTERM] {
        let folder = Folder::new("backup");
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut child = Command::new(SERVER)
            .args(["backup", &silent.local_addr().unwrap().to_string()])
            .arg(folder.0.join("board"))
            .spawn()
            .unwrap();
        let _open = silent.accept().unwrap();
        let sent = Command::new("kill")
            .args([format!("-{signal}"), child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        let status = exit(&mut child);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(status.and_then(|s| s.signal()), Some(signal));
    }
}

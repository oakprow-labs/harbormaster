//! One run of an agent: starting it, keeping its output and ending it with everything it
//! started.
//!
//! The standard input of a run is an empty file that the run has locked. The lock is gone
//! when the last process that has it open is gone, whoever started that and whether the
//! waker still lives or not. A process id could not show that, as ids are used again.
//!
//! An agent can let go of its input and go on. So a run that another waker started is over
//! only if the lock is gone and its process group too.
//!
//! The next waker has to know that group whenever this one dies. So a run begins as a shell
//! that waits: it becomes the program once the group is on disk, and ends if the waker does.
//!
//! A run that keeps its stream has its standard output and its errors apart, as `streams`
//! says.

use std::fs::{File, OpenOptions};
use std::io::{self, PipeWriter, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::unix::pipe::Receiver;
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use crate::config::Session;
use crate::fnv;
use crate::rules::Start;
use crate::run;
use crate::state_file::private;
use crate::streams::{MOST_STREAM, RunStream};
use crate::waker::now;

/// How long a run has between the request to end and the end by force.
pub(crate) const GRACE: Duration = Duration::from_secs(5);

/// How long to wait before another look at whether a run is over.
const LOOK_AGAIN: Duration = Duration::from_millis(500);

/// How much later than the start in the state, in seconds, a run may have begun. The write
/// of the state is between the two.
const START_TAKES: i64 = 10;

/// How much is kept of one output of a run, in bytes, and what says that there was more.
#[derive(Clone, Copy)]
struct Cap {
    most: usize,
    note: &'static [u8],
}

const LOG: Cap = Cap {
    most: 1 << 20,
    note: b"\n[the rest is left out]\n",
};

/// A stream is read line by line, so no line is added to it.
const STREAM: Cap = Cap {
    most: MOST_STREAM,
    note: b"",
};

/// Waits for the word, then becomes the program, which has the same process id. If the waker
/// is gone there is no word, and it ends. The program and its arguments are parameters, so
/// the shell reads nothing in them.
///
/// A shell that cannot start the program ends with 126 or 127. Bash 3.2, the `/bin/sh` of
/// macOS, can end with 1, as an agent can. With `execfail` it goes on instead, and a shell
/// that goes on after `exec` has failed to start the program.
macro_rules! wait_then_run_with {
    ($files:literal) => {
        concat!(
            r#"read -r word && [ "$word" = go ] || exit 1
[ -z "${BASH_VERSION-}" ] || shopt -s execfail
exec "$@" "#,
            $files,
            r#"
code=$?
[ "$code" -gt 125 ] || code=126
exit "$code""#
        )
    };
}

/// Until the word the lock is where errors go, as a program can be given no other open file.
const WAIT_FOR_THE_WORD: &str = wait_then_run_with!("<&2 2>&1");

/// The same for a run that keeps its stream. The word comes through a socket, which then
/// takes the errors.
const WAIT_WITH_A_STREAM: &str = wait_then_run_with!("3<&0 <&2 2>&3 3<&-");

/// How a run went.
#[derive(Debug)]
pub(crate) enum How {
    Well,
    Failed(String),
    /// The waker ended it because it ends itself.
    CutOff,
}

/// Becomes true when all runs are to be ended.
pub(crate) type Cut = watch::Receiver<bool>;

/// The files of one session in the waker's folder.
#[derive(Debug, Clone)]
pub(crate) struct Files {
    lock: PathBuf,
    output: PathBuf,
}

/// The part of the names of a session's files that is its own. A session's name can have
/// `..`, `\` and the like in it, so this has only its letters and digits. The hash keeps two
/// names apart, also where `A` and `a` are one.
pub(crate) fn file_name(session: &str) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
    let start: String = session.chars().take(40).map(plain).collect();
    format!("{start}-{}", fnv::hash(session.as_bytes()))
}

impl Files {
    pub(crate) fn new(folder: &Path, session: &str) -> Self {
        let name = file_name(session);
        Self {
            lock: folder.join(format!("run-{name}.lock")),
            output: folder.join(format!("output-{name}.log")),
        }
    }

    /// The locked file for the standard input of a run. An error if a run has it.
    fn take(&self) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(true);
        let file = private(&mut options).open(&self.lock)?;
        file.try_lock()?;
        Ok(file)
    }

    /// Whether no process of a run is left. If that is unknown, one may be.
    pub(crate) fn is_free(&self) -> bool {
        self.take().is_ok()
    }

    async fn free(&self) {
        while !self.is_free() {
            sleep(LOOK_AGAIN).await;
        }
    }
}

/// An agent that was started. Dropping it ends only the program itself.
pub(crate) struct Run {
    child: Child,
    group: u32,
    /// Gives whether it left out a part of what was printed.
    output: JoinHandle<bool>,
    /// Reads the errors of a run whose output is its stream alone.
    errors: Option<JoinHandle<()>>,
    /// Why the stream is not whole, if a write of it failed.
    failed: Arc<OnceLock<io::Error>>,
    files: Files,
}

/// A run that is over.
pub(crate) struct Finished {
    pub(crate) how: How,
    /// Why the output is not whole, if a write of its stream failed.
    pub(crate) not_whole: Option<String>,
    /// Whether a part of the output was left out, or may have been.
    pub(crate) cut: bool,
}

/// A run whose program has not begun. Dropping it ends it.
pub(crate) struct Waiting {
    run: Run,
    word: Word,
}

/// Where the word to begin goes.
enum Word {
    Pipe(PipeWriter),
    /// The errors of the agent come back the same way, and go to the log.
    Socket {
        word: UnixStream,
        errors: tokio::net::UnixStream,
        log: File,
    },
}

impl Waiting {
    pub(crate) fn group(&self) -> u32 {
        self.run.group
    }

    /// Lets the program begin. The state on disk must have the group by now.
    pub(crate) fn go(mut self) -> Run {
        // An error means that the shell has ended, which `finish` sees.
        match self.word {
            Word::Pipe(mut word) => {
                let _ = word.write_all(b"go\n");
            }
            Word::Socket {
                mut word,
                errors,
                log,
            } => {
                let _ = word.write_all(b"go\n");
                self.run.errors = Some(tokio::spawn(async move {
                    // As for all output of a run without a stream, nothing is said.
                    keep(errors, log, LOG, |_| {}).await;
                }));
            }
        }
        self.run
    }
}

impl Run {
    /// Prepares the session's program. What woke it is only in its environment.
    pub(crate) fn prepare(session: &Session, start: &Start, files: Files) -> io::Result<Waiting> {
        Self::launch(session, start, files, None)
    }

    /// The same for a run that keeps its stream.
    pub(crate) fn prepare_streamed(
        session: &Session,
        start: &Start,
        files: Files,
        stream: RunStream,
    ) -> io::Result<Waiting> {
        Self::launch(session, start, files, Some(stream))
    }

    fn launch(
        session: &Session,
        start: &Start,
        files: Files,
        stream: Option<RunStream>,
    ) -> io::Result<Waiting> {
        run::can_be_started(&session.program)?;
        let input = files.take()?;
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        let log = private(&mut options).open(&files.output)?;
        let (from, to) = io::pipe()?;
        let from = Receiver::from_owned_fd(OwnedFd::from(from))?;

        let is_stream = stream.is_some();
        let (text, wait, word, kept, cap) = match stream {
            None => {
                let (wait, word) = io::pipe()?;
                let wait = Stdio::from(wait);
                (WAIT_FOR_THE_WORD, wait, Word::Pipe(word), log, LOG)
            }
            Some(stream) => {
                let wait = Stdio::from(OwnedFd::from(stream.theirs));
                let word = Word::Socket {
                    word: stream.word,
                    errors: stream.errors,
                    log,
                };
                (WAIT_WITH_A_STREAM, wait, word, stream.file, STREAM)
            }
        };

        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", text, "sh"])
            .arg(&session.program)
            .args(&session.args)
            .stdin(wait)
            .stdout(to)
            .stderr(input)
            .process_group(0)
            .kill_on_drop(true);
        if let Some(dir) = &session.dir {
            command.current_dir(dir);
        }
        for (name, value) in [
            ("SESSION", Some(start.session.clone())),
            ("TASK", start.task.clone()),
            ("TASKS", Some(start.tasks.to_string())),
            ("NOTE", start.note.clone()),
            ("NOTE_TASK", start.note_task.clone()),
            ("PINGS", Some(start.pings.to_string())),
        ] {
            let name = format!("HARBORMASTER_WAKER_{name}");
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        let child = command.spawn()?;
        let group = child
            .id()
            .ok_or_else(|| io::Error::other("it has no process id"))?;
        let failed = Arc::new(OnceLock::new());
        let failure = Arc::clone(&failed);
        let output = tokio::spawn(copy(from, kept, cap, move |e| {
            // The log is where a failed write to it would be said.
            if is_stream {
                let _ = failure.set(e);
            }
        }));
        let run = Self {
            child,
            group,
            output,
            errors: None,
            failed,
            files,
        };
        Ok(Waiting { run, word })
    }

    /// Waits for the end of the run, or ends it after `limit` or on `cut`. When this
    /// returns, nothing of the run has its input open any more.
    pub(crate) async fn finish(mut self, limit: Duration, mut cut: Cut) -> Finished {
        let how = tokio::select! {
            status = self.child.wait() => match status {
                Ok(status) if status.success() => How::Well,
                // The shell gives these; its reason is in the output.
                Ok(status) if matches!(status.code(), Some(126 | 127)) => {
                    How::Failed(format!("could not start, or ended as if: {status}"))
                }
                Ok(status) => How::Failed(status.to_string()),
                Err(e) => How::Failed(e.to_string()),
            },
            () = sleep(limit) => too_long(),
            () = is_cut(&mut cut) => How::CutOff,
        };
        // Also after a good end: what is left in the group would run with no limit. As long
        // as something is left, the system gives the number to no other group.
        end_group(self.group).await;
        let _ = self.child.wait().await;
        // Something that left the group may still have the output open.
        let mut output_cut = None;
        let read = async {
            output_cut = Some((&mut self.output).await.unwrap_or(true));
            if let Some(errors) = &mut self.errors {
                let _ = errors.await;
            }
        };
        if timeout(Duration::from_secs(1), read).await.is_err() {
            self.output.abort();
            if let Some(errors) = &self.errors {
                errors.abort();
            }
        }
        // A reading that was stopped is waited for, so that nothing is written after this.
        let output_cut = match output_cut {
            Some(output_cut) => output_cut,
            None => (&mut self.output).await.unwrap_or(true),
        };
        self.files.free().await;
        Finished {
            how,
            not_whole: self.failed.get().map(ToString::to_string),
            cut: output_cut,
        }
    }
}

/// A run that another waker started.
pub(crate) struct OldRun {
    files: Files,
    /// As the state has it. If it has none, the program never began.
    group: Option<u32>,
    pub(crate) left: Left,
}

/// What there was of an old run when this waker began.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Left {
    Nothing,
    /// It goes on, and this is its group.
    Group(u32),
    /// Something has the lock, but no group is known. The shell that waits has it for a
    /// moment after its waker died.
    NoGroup,
    /// The number of its group is in use, by the run or by something that got it later.
    Unsure(u32),
}

impl OldRun {
    /// `started` is when it was started, in Unix seconds.
    pub(crate) async fn find(files: Files, group: Option<u32>, started: i64) -> Self {
        let left = match (files.is_free(), group) {
            (false, Some(group)) => Left::Group(group),
            (false, None) => Left::NoGroup,
            (true, Some(group)) if may_exist(group).await => {
                if is_led_since(group, started).await {
                    Left::Group(group)
                } else {
                    Left::Unsure(group)
                }
            }
            (true, _) => Left::Nothing,
        };
        Self { files, group, left }
    }

    /// Waits until nothing is left of the run and its group.
    async fn over(&self) {
        loop {
            self.files.free().await;
            match self.group {
                Some(group) if may_exist(group).await => sleep(LOOK_AGAIN).await,
                _ => return,
            }
        }
    }

    /// Waits for the end of the run, or ends it after `limit` or on `cut`, if its group is
    /// known for sure.
    pub(crate) async fn finish(self, limit: Duration, mut cut: Cut) -> How {
        let unseen = How::Failed("nobody saw how it ended".into());
        if self.left == Left::Nothing {
            return unseen;
        }
        let how = tokio::select! {
            biased;
            () = self.over() => return unseen,
            () = sleep(limit) => too_long(),
            () = is_cut(&mut cut) => How::CutOff,
        };
        if let Left::Group(group) = self.left {
            end_group(group).await;
        }
        self.over().await;
        how
    }
}

fn too_long() -> How {
    How::Failed("it took too long".into())
}

async fn is_cut(cut: &mut Cut) {
    // An error means that the waker is gone, which is the same.
    let _ = cut.wait_for(|cut| *cut).await;
}

/// [`copy`] for an output of which nobody asks whether it is whole.
async fn keep(from: impl AsyncRead + Unpin, to: File, cap: Cap, failed: impl FnMut(io::Error)) {
    copy(from, to, cap, failed).await;
}

/// Copies the output of a run up to the limit, and reads the rest so that the run can go on.
/// Returns when the output ends, and whether a part of it was left out. A write that fails is
/// told to `failed` at once, as the end may never be seen.
async fn copy(
    mut from: impl AsyncRead + Unpin,
    mut to: File,
    cap: Cap,
    mut failed: impl FnMut(io::Error),
) -> bool {
    // None once something was left out.
    let mut left = Some(cap.most);
    let mut buffer = [0; 8 * 1024];
    loop {
        let read = match from.read(&mut buffer).await {
            Ok(0) => return left.is_none(),
            Ok(read) => read,
            Err(_) => return true,
        };
        let Some(room) = left else { continue };
        let kept = &buffer[..read.min(room)];
        let mut written = to.write_all(kept);
        if read > room {
            written = written.and_then(|()| to.write_all(cap.note));
        }
        left = (written.is_ok() && read <= room).then(|| room - read);
        if let Err(e) = written {
            failed(e);
        }
    }
}

/// Asks every process of the group to end, and ends what is left after a while.
async fn end_group(group: u32) {
    if send(group, "TERM").await {
        sleep(GRACE).await;
        send(group, "KILL").await;
    }
}

/// Sends a signal to a whole group; false if there is none. While `kill` cannot be started,
/// as on a machine with no room for more processes, it is tried again.
async fn send(group: u32, name: &str) -> bool {
    loop {
        match signal(group, name).await {
            Some(sent) => return sent,
            None => sleep(LOOK_AGAIN).await,
        }
    }
}

/// Whether there is a group with this number. If that is unknown, there may be.
pub(crate) async fn may_exist(group: u32) -> bool {
    signal(group, "0").await != Some(false)
}

/// Sends a signal to a whole group, or none if the name is `0`: whether there is a group to
/// send it to, if that can be told. The standard library cannot do this, so the system's
/// `kill` program does.
async fn signal(group: u32, name: &str) -> Option<bool> {
    // To `kill`, 0 is the waker's own group and -1 is every process there is.
    if group <= 1 {
        return Some(false);
    }
    kill(&format!("-{group}"), name).await
}

/// Asks the waker with this process id to end. False if that process is no waker, or if
/// that cannot be told.
pub(crate) async fn ask_waker_to_end(id: u32) -> bool {
    is_waker(id).await && kill(&id.to_string(), "TERM").await == Some(true)
}

/// Whether the process with this id is a waker, by the name of its program. The id was
/// written by a waker that may be long gone.
pub(crate) async fn is_waker(id: u32) -> bool {
    // Linux cuts the name after 15 bytes; macOS gives the whole path.
    const NAME: &str = "harbormaster-wa";
    let name = ps(id, "comm=").await.unwrap_or_default();
    let name = name.trim().rsplit('/').next();
    id > 1 && name.is_some_and(|name| name.starts_with(NAME))
}

async fn kill(target: &str, name: &str) -> Option<bool> {
    let status = system("kill")?
        .args(["-s", name, "--", target])
        .stdout(Stdio::null())
        .status()
        .await;
    match status.ok()?.code()? {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

/// Whether the first process of the group is there and began when the run did. A number is
/// given out again only after its group is gone, so a later group began later.
pub(crate) async fn is_led_since(group: u32, started: i64) -> bool {
    let age = ps(group, "etime=").await.as_deref().and_then(seconds);
    age.is_some_and(|age| {
        let began = now().saturating_sub(age);
        // Both clocks are cut to whole seconds.
        (started.saturating_sub(1)..=started.saturating_add(START_TAKES)).contains(&began)
    })
}

/// What `ps` says about one process.
async fn ps(id: u32, what: &str) -> Option<String> {
    let output = system("ps")?
        .args(["-o", what, "-p", &id.to_string()])
        .output()
        .await;
    String::from_utf8(output.ok()?.stdout).ok()
}

/// The seconds in a time as `ps` writes it: `[[days-]hours:]minutes:seconds`.
fn seconds(time: &str) -> Option<i64> {
    let (days, time) = time.trim().split_once('-').unwrap_or(("0", time.trim()));
    let mut seconds: i64 = days.parse().ok()?;
    let parts: Vec<_> = time.split(':').collect();
    let hours = match parts.len() {
        2 => &["0"][..],
        3 => &[],
        _ => return None,
    };
    for (part, size) in hours.iter().chain(&parts).zip([24, 60, 60]) {
        let part = part.parse().ok().filter(|part| (0..size).contains(part))?;
        seconds = seconds.checked_mul(size)?.checked_add(part)?;
    }
    Some(seconds)
}

/// A program of the system, not one that the search path names.
fn system(name: &str) -> Option<Command> {
    let path = ["/bin", "/usr/bin"].map(|folder| Path::new(folder).join(name));
    let mut command = Command::new(path.into_iter().find(|path| path.exists())?);
    command.stdin(Stdio::null()).stderr(Stdio::null());
    Some(command)
}

/// Tries it out: whether a process in a group of its own can be ended through its group, and
/// whether it shows that the group is there and then gone.
pub(crate) async fn can_end_groups() -> bool {
    use std::os::unix::process::ExitStatusExt;

    // It waits for input that never comes, and ends by itself when the waker does.
    let child = Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = child else {
        return false;
    };
    let input = child.stdin.take();
    let Some(group) = child.id() else {
        return false;
    };
    let sent = signal(group, "0").await == Some(true) && signal(group, "KILL").await == Some(true);
    let ended = sent
        && matches!(timeout(GRACE, child.wait()).await, Ok(Ok(status)) if status.signal() == Some(9))
        && signal(group, "0").await == Some(false);
    drop(input);
    ended
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use tokio::sync::Mutex;
    use tokio::time::timeout;

    use super::{Files, Run, WAIT_FOR_THE_WORD, WAIT_WITH_A_STREAM, ask_waker_to_end, seconds};
    #[cfg(target_os = "linux")]
    use super::{STREAM, keep};
    use crate::config::Config;
    use crate::rules::Start;
    use crate::streams::RunStream;

    /// Held while a test here starts programs. Until a new process has become its program, it
    /// has a copy of all open files of this one, and so of the lock that another test looks at.
    static STARTS: Mutex<()> = Mutex::const_new(());

    /// The shells that `/bin/sh` can be and that a test can count on.
    const SHELLS: [&[&str]; 3] = [&["/bin/sh"], &["bash"], &["bash", "--posix"]];

    /// Bash 3.2, the `/bin/sh` of macOS, ends with 1 if the system cannot start a program
    /// that is there, and goes on after it only with `execfail`. Newer ones give 127.
    const OLD_BASH: &str = "exec() { echo \"$1: bad interpreter\" >&2; \
                            shopt -q execfail && return 1; exit 1; }\n";

    /// Runs this text as the waker does, and gives the exit code and all that was printed.
    fn wait_and_run(shell: &[&str], text: &str, word: &str, program: &[&str]) -> (i32, String) {
        let _alone = STARTS.blocking_lock();
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        ours.write_all(word.as_bytes()).unwrap();
        ours.shutdown(Shutdown::Write).unwrap();
        let output = std::process::Command::new(shell[0])
            .args(&shell[1..])
            .args(["-c", text, "sh"])
            .args(program)
            .stdin(OwnedFd::from(theirs))
            .stderr(std::process::Stdio::null())
            .output()
            .unwrap();
        let mut said = String::from_utf8(output.stdout).unwrap();
        ours.read_to_string(&mut said).unwrap();
        (output.status.code().unwrap(), said)
    }

    #[test]
    fn a_program_that_no_shell_can_start_ends_with_126_or_127_and_a_reason() {
        let name = format!("harbormaster-waker-no-shell-{}", std::process::id());
        let agent = std::env::temp_dir().join(name);
        std::fs::write(&agent, "#!/nowhere/shell\n").unwrap();
        std::fs::set_permissions(&agent, PermissionsExt::from_mode(0o700)).unwrap();
        let mut ends = Vec::new();
        for text in [WAIT_FOR_THE_WORD, WAIT_WITH_A_STREAM] {
            let old = format!("{OLD_BASH}{text}");
            let shells = SHELLS.map(|shell| (shell, text));
            for (shell, text) in shells.into_iter().chain([(SHELLS[1], &*old)]) {
                let (code, said) = wait_and_run(shell, text, "go\n", &[agent.to_str().unwrap()]);
                ends.push((shell, text.to_owned(), code, said));
            }
        }
        std::fs::remove_file(&agent).unwrap();
        for (shell, text, code, said) in ends {
            assert!(matches!(code, 126 | 127), "{shell:?} {code}: {text}");
            assert!(said.contains("harbormaster-waker-no-shell"), "{said:?}");
        }
    }

    #[test]
    fn the_exit_code_and_the_arguments_of_a_program_stay_as_they_are() {
        let script = r#"printf '<%s>' "$@"; exit "$1""#;
        for shell in SHELLS {
            for text in [WAIT_FOR_THE_WORD, WAIT_WITH_A_STREAM] {
                for code in [0, 1, 3, 125, 126, 127, 255] {
                    let first = code.to_string();
                    let odd = ["", "a  b", "$(echo bad)", "'\"\\", "-n", "two\nlines"];
                    let program = [&["/bin/sh", "-c", script, "agent", &first], &odd[..]].concat();
                    let said = format!("<{first}><{}>", odd.join("><"));
                    let ended = wait_and_run(shell, text, "go\n", &program);
                    assert_eq!(ended, (code, said), "{shell:?}: {text}");
                }
            }
        }
    }

    #[test]
    fn a_program_does_not_begin_without_the_right_word() {
        for shell in SHELLS {
            for text in [WAIT_FOR_THE_WORD, WAIT_WITH_A_STREAM] {
                for word in ["", "go", "\n", "stop\n", "go on\n", "go\\\n"] {
                    let ended = wait_and_run(shell, text, word, &["/bin/echo", "began"]);
                    assert_eq!(ended, (1, String::new()), "{shell:?} {word:?}: {text}");
                }
            }
        }
    }

    /// As when the waker is killed before it has written the group.
    #[tokio::test]
    async fn a_program_does_not_begin_if_its_waker_dies_first() {
        let _alone = STARTS.lock().await;
        let name = format!("harbormaster-waker-agent-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir(&folder).unwrap();
        let dir = folder.display();
        let text = format!("[pc/a]\nprogram = /bin/sh\narg = -c\narg = touch began\ndir = {dir}");
        let session = &Config::parse(&text).unwrap().sessions[0];
        let start = Start {
            session: "pc/a".into(),
            task: None,
            tasks: 0,
            note: None,
            note_task: None,
            pings: 0,
        };
        let files = Files::new(&folder, "pc/a");
        let waiting = Run::prepare(session, &start, files.clone()).unwrap();
        assert!(!files.is_free());
        // Only the pipe is closed here, as nobody else would end the shell.
        let mut run = waiting.run;
        drop(waiting.word);
        let ended = timeout(Duration::from_secs(60), run.child.wait()).await;
        let began = folder.join("began").exists();
        let is_free = files.is_free();
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(!ended.unwrap().unwrap().success());
        assert!(!began && is_free);
    }

    /// The same for a run that keeps its stream, where the word goes through a socket.
    #[tokio::test]
    async fn a_program_with_a_stream_does_not_begin_if_its_waker_dies_first() {
        let _alone = STARTS.lock().await;
        let name = format!("harbormaster-waker-agent-stream-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let streams = folder.join("streams");
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(&streams).unwrap();
        let dir = folder.display();
        let text = format!("[pc/a]\nprogram = /bin/sh\narg = -c\narg = touch began\ndir = {dir}");
        let session = &Config::parse(&text).unwrap().sessions[0];
        let start = Start {
            session: "pc/a".into(),
            task: None,
            tasks: 0,
            note: None,
            note_task: None,
            pings: 0,
        };
        let files = Files::new(&folder, "pc/a");
        let stream = RunStream::in_folder(&streams).unwrap();
        let waiting = Run::prepare_streamed(session, &start, files.clone(), stream).unwrap();
        let mut run = waiting.run;
        drop(waiting.word);
        let ended = timeout(Duration::from_secs(60), run.child.wait()).await;
        let began = folder.join("began").exists();
        let is_free = files.is_free();
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(!ended.unwrap().unwrap().success());
        assert!(!began && is_free);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_reader_reads_on_after_a_write_that_failed() {
        use tokio::io::AsyncWriteExt;

        let (mut to, from) = tokio::net::UnixStream::pair().unwrap();
        let full = std::fs::OpenOptions::new().write(true).open("/dev/full");
        let send = async move { to.write_all(&vec![0; 3 << 20]).await };
        let mut failed = None;
        let keeps = keep(from, full.unwrap(), STREAM, |e| failed = Some(e));
        let both = async { tokio::join!(keeps, send) };
        let ((), sent) = timeout(Duration::from_secs(60), both).await.unwrap();
        assert!(failed.is_some());
        sent.unwrap();
    }

    #[tokio::test]
    async fn a_program_that_is_no_waker_is_not_asked_to_end() {
        let _alone = STARTS.lock().await;
        let mut other = std::process::Command::new("/bin/cat")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        assert!(!ask_waker_to_end(other.id()).await);
        // It ends when its input does, and not by a signal.
        drop(other.stdin.take());
        assert!(other.wait().unwrap().success());
    }

    #[test]
    fn a_time_of_ps_is_read_in_all_its_forms() {
        for (time, expected) in [
            ("   00:00\n", Some(0)),
            ("01:09", Some(69)),
            ("59:59", Some(3599)),
            ("01:00:00", Some(3600)),
            ("23:59:59", Some(86_399)),
            ("1-00:00:00", Some(86_400)),
            ("123-04:05:06", Some(123 * 86_400 + 4 * 3600 + 5 * 60 + 6)),
            ("", None),
            ("7", None),
            ("00:60", None),
            ("24:00:00", None),
            ("-1:00", None),
            ("1:2:3:4", None),
            ("9223372036854775807-00:00:00", None),
        ] {
            assert_eq!(seconds(time), expected, "{time:?}");
        }
    }
}

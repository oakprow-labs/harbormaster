//! One run of an agent: starting it, keeping its output and ending it with everything it
//! started.
//!
//! The standard input of a run is an empty file that the run has locked. The lock is gone
//! when the last process that has it open is gone, whoever started that and whether the
//! waker still lives or not. A process id could not show that, as ids are used again.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe::Receiver;
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use crate::config::Session;
use crate::fnv;
use crate::rules::Start;
use crate::state_file::private;

/// How long a run has between the request to end and the end by force.
const GRACE: Duration = Duration::from_secs(5);

/// How much of a run's output is kept, in bytes.
const MOST_OUTPUT: usize = 1 << 20;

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

impl Files {
    /// A session's name can have `..`, `\` and the like in it, so the file has only its
    /// letters and digits. The hash keeps two names apart, also where `A` and `a` are one.
    pub(crate) fn new(folder: &Path, session: &str) -> Self {
        let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
        let start: String = session.chars().take(40).map(plain).collect();
        let name = format!("{start}-{}", fnv::hash(session.as_bytes()));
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
            sleep(Duration::from_millis(500)).await;
        }
    }
}

/// An agent that was started. Dropping it ends only the program itself.
pub(crate) struct Run {
    child: Child,
    group: u32,
    output: JoinHandle<()>,
    files: Files,
}

impl Run {
    /// Starts the session's program. What woke it is only in its environment.
    pub(crate) fn start(session: &Session, start: &Start, files: Files) -> io::Result<Self> {
        let input = files.take()?;
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        let log = private(&mut options).open(&files.output)?;
        let (from, to) = io::pipe()?;
        let from = Receiver::from_owned_fd(OwnedFd::from(from))?;

        let mut command = Command::new(&session.program);
        command
            .args(&session.args)
            .stdin(input)
            .stdout(to.try_clone()?)
            .stderr(to)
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
        Ok(Self {
            child,
            group,
            output: tokio::spawn(keep(from, log)),
            files,
        })
    }

    pub(crate) fn group(&self) -> u32 {
        self.group
    }

    /// Waits for the end of the run, or ends it after `limit` or on `cut`. When this
    /// returns, nothing of the run has its input open any more.
    pub(crate) async fn finish(mut self, limit: Duration, mut cut: Cut) -> How {
        let how = tokio::select! {
            status = self.child.wait() => match status {
                Ok(status) if status.success() => How::Well,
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
        if timeout(Duration::from_secs(1), &mut self.output)
            .await
            .is_err()
        {
            self.output.abort();
        }
        self.files.free().await;
        how
    }
}

/// Waits for the end of a run that another waker started, or ends it after `limit` or on
/// `cut`, if its group is known.
pub(crate) async fn finish_old(
    files: Files,
    group: Option<u32>,
    limit: Duration,
    mut cut: Cut,
) -> How {
    let how = tokio::select! {
        biased;
        () = files.free() => return How::Failed("nobody saw how it ended".into()),
        () = sleep(limit) => too_long(),
        () = is_cut(&mut cut) => How::CutOff,
    };
    // The lock is held, so something of the run is left. Only if all of that has left the
    // group could the number be that of another one by now.
    if let Some(group) = group {
        end_group(group).await;
    }
    files.free().await;
    how
}

fn too_long() -> How {
    How::Failed("it took too long".into())
}

async fn is_cut(cut: &mut Cut) {
    // An error means that the waker is gone, which is the same.
    let _ = cut.wait_for(|cut| *cut).await;
}

/// Copies the output of a run up to the limit, and reads the rest so that the run can go on.
async fn keep(mut from: Receiver, mut to: File) {
    let mut left = Some(MOST_OUTPUT);
    let mut buffer = [0; 8 * 1024];
    while let Ok(read @ 1..) = from.read(&mut buffer).await {
        let Some(room) = left else { continue };
        let kept = &buffer[..read.min(room)];
        let mut written = to.write_all(kept);
        if read > room {
            written = written.and_then(|()| to.write_all(b"\n[the rest is left out]\n"));
        }
        left = (written.is_ok() && read <= room).then(|| room - read);
    }
}

/// Asks every process of the group to end, and ends what is left after a while.
async fn end_group(group: u32) {
    if signal(group, "TERM").await {
        sleep(GRACE).await;
        signal(group, "KILL").await;
    }
}

/// Sends a signal to a whole group; false if there is none, or if it did not work. The
/// standard library cannot do this, so the system's `kill` program does.
async fn signal(group: u32, name: &str) -> bool {
    // To `kill`, 0 is the waker's own group and -1 is every process there is.
    if group <= 1 {
        return false;
    }
    let program = ["/bin/kill", "/usr/bin/kill"]
        .into_iter()
        .find(|path| Path::new(path).exists());
    let Some(program) = program else {
        return false;
    };
    let status = Command::new(program)
        .args(["-s", name, "--", &format!("-{group}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    status.is_ok_and(|status| status.success())
}

/// Tries it out: whether a process in a group of its own can be ended through its group.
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
    let sent = signal(group, "KILL").await;
    let ended = sent
        && matches!(timeout(GRACE, child.wait()).await, Ok(Ok(status)) if status.signal() == Some(9));
    drop(input);
    ended
}

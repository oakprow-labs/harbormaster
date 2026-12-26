use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::Instant;

type Job = Box<dyn FnOnce() + Send>;

/// Threads for the reads that can take long (ADR 0089), and for checkpoints. A thread
/// ends when nothing waits for one. They belong to no runtime, so a job goes on whether
/// or not its future is polled, and waits for no other work of the caller's.
pub(crate) struct Readers {
    most: usize,
    spawn: fn(Job) -> io::Result<()>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    threads: usize,
    waiting: VecDeque<Job>,
}

/// Half of the processors, to leave some to short requests and to reads of another kind,
/// but never only one thread: then one long read would hold up the next.
fn most_at_once(processors: usize) -> usize {
    processors.div_ceil(2).max(2)
}

fn spawn(work: Job) -> io::Result<()> {
    let thread = thread::Builder::new().name("crewlog-read".into());
    thread.spawn(work).map(drop)
}

impl Readers {
    pub(crate) fn new() -> Arc<Self> {
        let processors = thread::available_parallelism().map_or(1, usize::from);
        Self::with(most_at_once(processors), spawn)
    }

    /// Jobs run one after the other, in the order they came.
    pub(crate) fn one_at_a_time() -> Arc<Self> {
        Self::with(1, spawn)
    }

    fn with(most: usize, spawn: fn(Job) -> io::Result<()>) -> Arc<Self> {
        Arc::new(Self {
            most,
            spawn,
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `job` on a thread as soon as fewer than `most` are at work, in turn. If the
    /// system gives no thread, it runs here.
    pub(crate) fn run(self: &Arc<Self>, job: Job) {
        {
            let mut state = self.state();
            state.waiting.push_back(job);
            if state.threads == self.most {
                return;
            }
            state.threads += 1;
        }
        let readers = Arc::clone(self);
        if (self.spawn)(Box::new(move || readers.work())).is_err() {
            self.work();
        }
    }

    fn work(&self) {
        while let Some(job) = self.take() {
            // A panic is the job's own failure: its caller gets no answer.
            drop(catch_unwind(AssertUnwindSafe(job)));
        }
    }

    fn take(&self) -> Option<Job> {
        let mut state = self.state();
        let job = state.waiting.pop_front();
        if job.is_none() {
            state.threads -= 1;
        }
        job
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs `f` to its end on this thread, without a runtime.
pub(crate) fn block_on<F: Future>(f: F) -> F::Output {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut f = pin!(f);
    loop {
        match f.as_mut().poll(&mut cx) {
            Poll::Ready(out) => return out,
            Poll::Pending => thread::park(),
        }
    }
}

/// Like [`block_on`], but gives `f` up and returns `None` at `deadline`.
pub(crate) fn block_until<F: Future>(deadline: Instant, f: F) -> Option<F::Output> {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(out) = f.as_mut().poll(&mut cx) {
            return Some(out);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        thread::park_timeout(left);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::{Duration, Instant};

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    /// A job that says that it has started and then waits for `end`.
    fn job(started: &Sender<u32>, name: u32, end: Receiver<()>) -> Job {
        let started = started.clone();
        Box::new(move || {
            started.send(name).unwrap();
            let _ = end.recv();
        })
    }

    /// One long read must leave a thread for the next, however small the machine is.
    #[test]
    fn half_of_the_processors_read_and_at_least_two_threads() {
        for (processors, most) in [(1, 2), (2, 2), (3, 2), (4, 2), (5, 3), (8, 4)] {
            assert_eq!(most_at_once(processors), most, "{processors} processors");
        }
    }

    #[test]
    fn a_job_runs_at_once_if_the_system_gives_no_thread() {
        let readers = Readers::with(1, |_| Err(io::Error::other("no thread")));
        let (started, start) = channel();
        for name in 0..2 {
            let (_, ended) = channel();
            readers.run(job(&started, name, ended));
            assert_eq!(start.try_recv(), Ok(name));
        }
    }

    #[test]
    fn jobs_run_in_turn_and_never_more_than_the_most_at_once() {
        let readers = Readers::with(2, spawn);
        let (started, start) = channel();
        let next = || start.recv_timeout(LIMIT).unwrap();
        let ends: Vec<_> = (0..4)
            .map(|name| {
                let (end, ended) = channel();
                readers.run(job(&started, name, ended));
                end
            })
            .collect();
        let mut first = [next(), next()];
        first.sort();
        assert_eq!(first, [0, 1]);
        assert!(start.recv_timeout(Duration::from_millis(100)).is_err());
        for (name, end) in ends.into_iter().enumerate().take(2) {
            drop(end);
            assert_eq!(next(), name as u32 + 2);
        }
    }

    #[test]
    fn a_thread_ends_when_nothing_waits_and_the_next_job_gets_a_new_one() {
        let readers = Readers::with(1, spawn);
        let (started, start) = channel();
        for name in 0..3 {
            readers.run(job(&started, name, channel().1));
            assert_eq!(start.recv_timeout(LIMIT), Ok(name));
            let since = Instant::now();
            while readers.state().threads > 0 {
                assert!(since.elapsed() < LIMIT, "the thread of job {name} is there");
                thread::yield_now();
            }
        }
    }

    #[test]
    fn a_panic_frees_the_thread_and_the_next_job_runs() {
        let readers = Readers::with(1, spawn);
        let (started, start) = channel();
        let (end, ended) = channel();
        readers.run(job(&started, 1, ended));
        readers.run(Box::new(|| panic!("a job that panics for a test")));
        readers.run(job(&started, 2, channel().1));
        drop(end);
        for name in [1, 2] {
            assert_eq!(start.recv_timeout(LIMIT), Ok(name));
        }
    }
}

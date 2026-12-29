//! Which section of the page a task is in, which badges it has, and how many ended
//! tasks are shown. All times are Unix seconds by the server's clock.

use std::cmp::Reverse;

/// A held task is quiet after this long without a sign of life: 2 hours.
pub const QUIET_SECONDS: i64 = 2 * 60 * 60;
/// An open task is old this long after its last change: 3 days.
pub const OLD_SECONDS: i64 = 3 * 24 * 60 * 60;
/// A task is passed around from this version on, up to [`NO_COUNT_VERSION`].
pub const PASSED_AROUND_VERSION: i64 = 10;
/// From this version on it is a time: a restore sets the version of a task that is not done to
/// Unix milliseconds (ADR 0063), and no count gets this high.
pub const NO_COUNT_VERSION: i64 = 1_000_000_000_000;
/// How many failed, and how many done, tasks the page shows.
pub const NEWEST_ENDED: usize = 50;
/// How many ended tasks with an open question it shows besides those, in each section.
pub const NEWEST_WITH_QUESTION: usize = 100;

/// The newest note on a task.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LastNote {
    /// The server did not say.
    #[default]
    Unknown,
    /// The task has no note.
    Missing,
    /// When the server received it.
    At(i64),
}

/// What the rules look at. The default for everything the server may not say is
/// "unknown", which the page shows and never counts as fine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Task<'a> {
    pub id: &'a str,
    pub state: &'a str,
    /// Rises by one each time the task is claimed, taken over, released, assigned,
    /// cancelled or reopened, and in a restore becomes a time. [`known_count`] tells the
    /// two apart.
    pub version: i64,
    /// When the claim ends; a claimed task without it has a claim that never does.
    pub lease_until: Option<i64>,
    /// When the task was last made, claimed, taken over, released, assigned, finished,
    /// cancelled or reopened, if known. A renewal is not a change, so for a claimed task
    /// this is "held since".
    pub changed_at: Option<i64>,
    pub last_note: LastNote,
    /// How many questions to a person are unanswered, if known.
    pub open_questions: Option<u64>,
}

/// The sections, in the order of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// Waiting on a person.
    Waiting,
    Stuck,
    Working,
    Open,
    Failed,
    Done,
    /// A state this page does not know.
    Other,
}

/// A mark on a task, with the number that is its reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    /// The claim ended this many seconds ago.
    ClaimEnded {
        seconds: i64,
    },
    ClaimWithoutEnd,
    /// Held, with neither a change nor a note for this many seconds.
    Quiet {
        seconds: i64,
    },
    /// Too little is known to rule out [`Quiet`](Self::Quiet).
    QuietUnknown,
    /// Open and unchanged for this many seconds.
    Old {
        seconds: i64,
    },
    OldUnknown,
    /// Claimed, taken over, released, assigned, cancelled or reopened this many times in all.
    PassedAround {
        times: i64,
    },
    /// Done or failed with an unanswered question.
    EndedWithQuestion,
    /// In a state this page does not know, with an unanswered question.
    HasQuestion,
    /// The server did not say whether a question is open.
    QuestionsUnknown,
}

/// Where a task goes on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    pub section: Section,
    pub badges: Vec<Badge>,
}

/// How often a task at this version was claimed, taken over, released, assigned,
/// cancelled or reopened, if known. The page calls each of these a change. A version
/// below zero cannot be a count either.
pub fn known_count(version: i64) -> Option<i64> {
    (0..NO_COUNT_VERSION).contains(&version).then_some(version)
}

/// Places a task: it goes into the first section that fits, with every badge that
/// applies. A limit is reached at exactly its second.
pub fn place(task: &Task<'_>, now: i64) -> Placement {
    let open = task.state == "open";
    let claimed = task.state == "claimed";
    let asks = has_question(task);
    let waiting = asks && (open || claimed);
    let ended_at = task.lease_until.filter(|&end| claimed && now >= end);
    let live = claimed && ended_at.is_none();

    let mut badges = Vec::new();
    if let Some(end) = ended_at {
        badges.push(Badge::ClaimEnded {
            seconds: now.saturating_sub(end),
        });
    }
    if claimed && task.lease_until.is_none() {
        badges.push(Badge::ClaimWithoutEnd);
    }
    if live && !waiting {
        badges.extend(quiet(task, now));
    }
    if open {
        badges.extend(old(task, now));
    }
    let stuck = badges.iter().any(|badge| {
        matches!(
            badge,
            Badge::ClaimEnded { .. }
                | Badge::ClaimWithoutEnd
                | Badge::Quiet { .. }
                | Badge::Old { .. }
        )
    });
    let passed_around = known_count(task.version)
        .filter(|&times| (open || claimed) && times >= PASSED_AROUND_VERSION)
        .map(|times| Badge::PassedAround { times });
    badges.extend(passed_around);

    // Being passed around does not make a task stuck while someone holds it.
    let section = match task.state {
        "open" | "claimed" if waiting => Section::Waiting,
        "open" | "claimed" if stuck || (passed_around.is_some() && !live) => Section::Stuck,
        "claimed" => Section::Working,
        "open" => Section::Open,
        "failed" => Section::Failed,
        "done" => Section::Done,
        _ => Section::Other,
    };
    if asks && matches!(section, Section::Failed | Section::Done) {
        badges.push(Badge::EndedWithQuestion);
    }
    if asks && section == Section::Other {
        badges.push(Badge::HasQuestion);
    }
    if task.open_questions.is_none() {
        badges.push(Badge::QuestionsUnknown);
    }
    Placement { section, badges }
}

fn has_question(task: &Task<'_>) -> bool {
    task.open_questions.is_some_and(|count| count > 0)
}

/// One recent time is enough to say that a holder is not quiet; to say that it is, both
/// times must be known, and that it is not waiting for an answer.
fn quiet(task: &Task<'_>, now: i64) -> Option<Badge> {
    let note = match task.last_note {
        LastNote::At(at) => Some(at),
        LastNote::Unknown | LastNote::Missing => None,
    };
    if let Some(latest) = task.changed_at.max(note) {
        let seconds = now.saturating_sub(latest);
        if seconds < QUIET_SECONDS {
            return None;
        }
        let all_known = task.changed_at.is_some()
            && task.last_note != LastNote::Unknown
            && task.open_questions.is_some();
        if all_known {
            return Some(Badge::Quiet { seconds });
        }
    }
    Some(Badge::QuietUnknown)
}

fn old(task: &Task<'_>, now: i64) -> Option<Badge> {
    let Some(changed_at) = task.changed_at else {
        return Some(Badge::OldUnknown);
    };
    let seconds = now.saturating_sub(changed_at);
    (seconds >= OLD_SECONDS).then_some(Badge::Old { seconds })
}

/// The failed or done tasks the page shows, as positions in the list they came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    /// Those with an open question, newest first, at most [`NEWEST_WITH_QUESTION`].
    pub with_question: Vec<usize>,
    /// How many more have an open question.
    pub more_with_question: usize,
    /// The others, newest first.
    pub newest: Vec<usize>,
    /// How many tasks are in this state in all.
    pub total: usize,
    /// False if a task in `newest` has no change time. Such tasks come last, in
    /// descending order of id, which says nothing about when they ended.
    pub order_known: bool,
}

/// The newest [`NEWEST_ENDED`] failed tasks. If missing change times leave it unknown
/// which those are, all of them.
pub fn newest_failed(tasks: &[Task<'_>]) -> Ended {
    let mut failed = newest_first(tasks, "failed");
    if all_timed(tasks, failed.newest.iter().take(NEWEST_ENDED)) {
        failed.newest.truncate(NEWEST_ENDED);
    }
    failed.order_known = all_timed(tasks, failed.newest.iter());
    failed
}

/// The newest [`NEWEST_ENDED`] done tasks, as far as change times are known.
pub fn newest_done(tasks: &[Task<'_>]) -> Ended {
    let mut done = newest_first(tasks, "done");
    done.newest.truncate(NEWEST_ENDED);
    done.order_known = all_timed(tasks, done.newest.iter());
    done
}

/// All tasks in `state`, those with an open question among the others.
pub fn all_ended(tasks: &[Task<'_>], state: &str) -> Ended {
    let newest = positions_newest_first(tasks, state);
    Ended {
        with_question: Vec::new(),
        more_with_question: 0,
        total: newest.len(),
        order_known: all_timed(tasks, newest.iter()),
        newest,
    }
}

fn positions_newest_first(tasks: &[Task<'_>], state: &str) -> Vec<usize> {
    let mut positions: Vec<usize> = (0..tasks.len())
        .filter(|&i| tasks[i].state == state)
        .collect();
    positions.sort_by_key(|&i| Reverse((tasks[i].changed_at, tasks[i].id)));
    positions
}

/// All tasks in `state`, with only those that have an open question limited.
fn newest_first(tasks: &[Task<'_>], state: &str) -> Ended {
    let positions = positions_newest_first(tasks, state);
    let total = positions.len();
    let (mut with_question, newest): (Vec<usize>, Vec<usize>) = positions
        .into_iter()
        .partition(|&i| has_question(&tasks[i]));
    let more_with_question = with_question.len().saturating_sub(NEWEST_WITH_QUESTION);
    with_question.truncate(NEWEST_WITH_QUESTION);
    Ended {
        with_question,
        more_with_question,
        newest,
        total,
        order_known: false,
    }
}

fn all_timed<'i>(tasks: &[Task<'_>], mut positions: impl Iterator<Item = &'i usize>) -> bool {
    positions.all(|&i| tasks[i].changed_at.is_some())
}

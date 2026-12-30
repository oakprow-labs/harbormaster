//! The two pages, written from what the last read of the board gave.
//!
//! The pages show when a task last changed and what was last noted on it, but do not show
//! yet whether it waits for a person. Questions are missing for every task, so the page
//! says that once in the sections it matters to, and not again on each task.

use std::borrow::Cow;

use harbormaster_client::Task;

use crate::board::{NEWEST_NOTES, Snapshot, View};
use crate::html::Html;
use crate::rules::{self, Badge, Ended, PASSED_AROUND_VERSION, Section, place};

/// The most characters shown of a title.
const TITLE: usize = 200;
/// The most characters shown of an id. The server takes no new one over 1024 bytes.
const ID: usize = 1024;
/// The most characters shown of anything else.
const SHORT: usize = 100;

// The text of a last note's cell names this number.
const _: () = assert!(NEWEST_NOTES == 200);

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The start of a page, up to the path that it loads every 30 seconds. Without a path, a
/// page opened at `/#stuck` could jump to that heading instead and never load again.
const START: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="refresh" content="30; url="#;
const AFTER_PATH: &str = r#"">
<title>harbormaster</title>
<link rel="stylesheet" href="/style.css">
</head>
<body>
<h1>harbormaster</h1>
"#;

const WAITING: &str = r#"<section id="waiting">
<h2>Waiting on a person</h2>
<p>Questions to a person are not shown yet. A task that waits for an answer is in one of the sections below and looks like any other.</p>
</section>
"#;

/// The name of a column, and what it says about a task at a time.
type Column = (&'static str, fn(&Task, i64) -> Cow<'_, str>);

const TIMES: Column = ("Times changed", |task, _| {
    rules::known_count(task.version).map_or("not known".into(), |times| times.to_string().into())
});
const LAST_CHANGED: Column = ("Last changed", last_changed);
const COLUMNS: &[Column] = &[
    ("State", |task, _| task.state.as_str().into()),
    ("Holder", owner),
    ("Claim ends", claim_end),
    TIMES,
    LAST_CHANGED,
];
const ENDED_COLUMNS: &[Column] = &[("Finished by", owner), TIMES, LAST_CHANGED];

/// A section with its tasks.
struct Part {
    id: &'static str,
    name: &'static str,
    /// How many tasks belong in it, also those that are not shown.
    total: usize,
    about: Html,
    /// The tasks that are shown, as positions in the snapshot.
    shown: Vec<usize>,
    columns: &'static [Column],
}

/// Every task in its section; of the done ones, 50.
pub fn board(view: &View) -> Html {
    page(view, "/", |html, snapshot| {
        let tasks: Vec<rules::Task<'_>> = snapshot.tasks.iter().map(known).collect();
        let sections: Vec<Section> = tasks
            .iter()
            .map(|task| place(task, snapshot.now).section)
            .collect();
        let part = |section, id, name, about| {
            let shown: Vec<usize> = (0..sections.len())
                .filter(|&i| sections[i] == section)
                .collect();
            Part {
                id,
                name,
                total: shown.len(),
                about,
                shown,
                columns: COLUMNS,
            }
        };
        let mut parts = vec![
            part(Section::Stuck, "stuck", "Stuck", about_stuck()),
            part(
                Section::Working,
                "working",
                "Working",
                paragraph("Claimed, and the claim has not ended."),
            ),
            part(
                Section::Open,
                "open",
                "Open",
                paragraph("Nobody holds these."),
            ),
            ended_part("failed", "Failed", rules::newest_failed(&tasks)),
            ended_part("done", "Done", rules::newest_done(&tasks)),
        ];
        let other = part(
            Section::Other,
            "other",
            "Other",
            paragraph("In a state that this page does not know."),
        );
        if other.total > 0 {
            parts.push(other);
        }
        html.fixed("<nav>\n<a href=\"#waiting\">Waiting on a person: not shown yet</a>\n");
        links(html, &parts);
        html.fixed("<a href=\"/finished\">All failed and done tasks</a>\n</nav>\n")
            .fixed(WAITING);
        write_parts(html, snapshot, &parts);
    })
}

/// All failed and all done tasks.
pub fn finished(view: &View) -> Html {
    page(view, "/finished", |html, snapshot| {
        let tasks: Vec<rules::Task<'_>> = snapshot.tasks.iter().map(known).collect();
        let parts = [
            ended_part("failed", "Failed", rules::all_ended(&tasks, "failed")),
            ended_part("done", "Done", rules::all_ended(&tasks, "done")),
        ];
        html.fixed("<nav>\n<a href=\"/\">The whole board</a>\n");
        links(html, &parts);
        html.fixed("</nav>\n");
        write_parts(html, snapshot, &parts);
    })
}

/// What the page reads about a task. The rest stays unknown.
fn known(task: &Task) -> rules::Task<'_> {
    rules::Task {
        id: &task.id,
        state: &task.state,
        version: task.version,
        lease_until: task.lease_until,
        ..rules::Task::default()
    }
}

fn page(view: &View, path: &'static str, tasks: impl Fn(&mut Html, &Snapshot)) -> Html {
    let mut html = Html::new();
    html.fixed(START).fixed(path).fixed(AFTER_PATH);
    match view {
        View::Current(snapshot) => {
            html.fixed("<p>Read at ")
                .text(&time_of_day(snapshot.now), SHORT)
                .fixed(" by the clock of the machine that serves this page.")
                .fixed(" The page loads again every 30 seconds.</p>\n");
            tasks(&mut html, snapshot);
        }
        View::Failed { trouble, last } => {
            html.fixed("<p class=\"away\">")
                .fixed(trouble.text())
                .fixed(".");
            match last {
                Some(last) => {
                    let age = i64::try_from(last.began.elapsed().as_secs()).unwrap_or(i64::MAX);
                    html.fixed(" This is how it looked at ")
                        .text(&time_of_day(last.now), SHORT)
                        .fixed(", ")
                        .text(&span(age), SHORT)
                        .fixed(" ago.</p>\n");
                    tasks(&mut html, last);
                }
                None => {
                    html.fixed("</p>\n");
                }
            }
        }
    }
    html.fixed("</body>\n</html>\n");
    html
}

fn paragraph(text: &'static str) -> Html {
    let mut html = Html::new();
    html.fixed("<p>").fixed(text).fixed("</p>\n");
    html
}

fn about_stuck() -> Html {
    let mut html = Html::new();
    html.fixed("<p>The claim has ended or has no end, or nobody holds the task and it was ")
        .fixed("changed ")
        .text(&PASSED_AROUND_VERSION.to_string(), SHORT)
        .fixed(" times or more. Not found yet: a holder who has gone quiet, and a task that ")
        .fixed("has been open for days. This page shows when a task last changed, but does ")
        .fixed("not use that to find old tasks yet.</p>\n");
    html
}

fn ended_part(id: &'static str, name: &'static str, ended: Ended) -> Part {
    let mut shown = ended.with_question;
    shown.extend(ended.newest);
    let mut about = Html::new();
    if ended.total > 0 {
        about
            .fixed("<p>")
            .text(&shown.len().to_string(), SHORT)
            .fixed(" of ")
            .text(&ended.total.to_string(), SHORT)
            .fixed(", sorted by id, last first; this page does not sort by when a task ")
            .fixed("ended yet. \"Times changed\" leaves out the end.");
        if shown.len() < ended.total {
            about.fixed(" <a href=\"/finished\">Show all</a>");
        }
        about.fixed("</p>\n");
    }
    Part {
        id,
        name,
        total: ended.total,
        about,
        shown,
        columns: ENDED_COLUMNS,
    }
}

fn links(html: &mut Html, parts: &[Part]) {
    for part in parts {
        html.fixed("<a href=\"#")
            .fixed(part.id)
            .fixed("\">")
            .fixed(part.name)
            .fixed(" ")
            .text(&part.total.to_string(), SHORT)
            .fixed("</a>\n");
    }
}

fn write_parts(html: &mut Html, snapshot: &Snapshot, parts: &[Part]) {
    for part in parts {
        html.fixed("<section id=\"")
            .fixed(part.id)
            .fixed("\">\n<h2>")
            .fixed(part.name)
            .fixed(" ")
            .text(&part.total.to_string(), SHORT)
            .fixed("</h2>\n")
            .append(&part.about);
        if part.shown.is_empty() {
            html.fixed("<p>None.</p>\n");
        } else {
            html.fixed("<table>\n<thead><tr><th>Task</th>");
            for (name, _) in part.columns {
                html.fixed("<th>").fixed(name).fixed("</th>");
            }
            html.fixed("<th>Last note</th></tr></thead>\n<tbody>\n");
            for &i in &part.shown {
                row(html, &snapshot.tasks[i], snapshot, part.columns);
            }
            html.fixed("</tbody>\n</table>\n");
        }
        html.fixed("</section>\n");
    }
}

fn row(html: &mut Html, task: &Task, snapshot: &Snapshot, columns: &[Column]) {
    let now = snapshot.now;
    html.fixed("<tr><td><strong>");
    if task.title.trim().is_empty() {
        html.fixed("(no title)");
    } else {
        html.text(&task.title, TITLE);
    }
    html.fixed("</strong> <code>")
        .text(&task.id, ID)
        .fixed("</code>");
    for reason in place(&known(task), now).badges.iter().filter_map(reason) {
        html.fixed(" <span class=\"badge\">")
            .append(&reason)
            .fixed("</span>");
    }
    html.fixed("</td>");
    for (name, value) in columns {
        html.fixed("<td data-label=\"").fixed(name).fixed("\">");
        // The phone layout leaves out a cell without anything in it.
        let value = value(task, now);
        if !value.is_empty() {
            html.text(&value, SHORT);
        }
        html.fixed("</td>");
    }
    html.fixed("<td data-label=\"Last note\">");
    last_note(html, task, snapshot);
    html.fixed("</td></tr>\n");
}

/// The author stands apart from the text, so that a text cannot name another one.
fn last_note(html: &mut Html, task: &Task, snapshot: &Snapshot) {
    let Some(notes) = &snapshot.last_notes else {
        html.fixed("not known");
        return;
    };
    let Some(note) = notes.by_task.get(&task.id) else {
        html.fixed(if notes.all {
            "none"
        } else {
            "none in the newest 200 notes"
        });
        return;
    };
    if note.text.trim().is_empty() {
        html.fixed("(no text)");
    } else {
        html.text(&note.text, SHORT);
    }
    html.fixed(" <span class=\"by\">by ")
        .text(&note.author, SHORT);
    match note.received_at {
        Some(at) => html
            .fixed(", ")
            .text(&span(snapshot.now.saturating_sub(at).max(0)), SHORT)
            .fixed(" ago</span>"),
        None => html.fixed(", time not known</span>"),
    };
}

fn reason(badge: &Badge) -> Option<Html> {
    let mut html = Html::new();
    match badge {
        Badge::ClaimEnded { seconds } => html
            .fixed("claim ended ")
            .text(&span(*seconds), SHORT)
            .fixed(" ago"),
        Badge::ClaimWithoutEnd => html.fixed("claim without an end"),
        Badge::PassedAround { times } => html
            .fixed("passed around: changed ")
            .text(&times.to_string(), SHORT)
            .fixed(" times"),
        // These need what the page does not read yet.
        Badge::Quiet { .. }
        | Badge::QuietUnknown
        | Badge::Old { .. }
        | Badge::OldUnknown
        | Badge::EndedWithQuestion
        | Badge::HasQuestion
        | Badge::QuestionsUnknown => return None,
    };
    Some(html)
}

fn owner(task: &Task, _now: i64) -> Cow<'_, str> {
    task.owner.as_deref().unwrap_or_default().into()
}

fn last_changed(task: &Task, now: i64) -> Cow<'_, str> {
    match task.updated_at {
        Some(at) => format!("{} ago", span(now.saturating_sub(at).max(0))).into(),
        None => "not known".into(),
    }
}

fn claim_end(task: &Task, now: i64) -> Cow<'_, str> {
    let claimed = task.state == "claimed";
    match task.lease_until {
        Some(end) if claimed && end > now => {
            let left = span(end.saturating_sub(now));
            format!("{}, in {left}", time_of_day(end)).into()
        }
        Some(end) => time_of_day(end).into(),
        None if claimed => "no end".into(),
        None => "".into(),
    }
}

fn time_of_day(unix: i64) -> String {
    let seconds = unix.rem_euclid(DAY);
    let (hours, minutes) = (seconds / HOUR, seconds % HOUR / MINUTE);
    format!("{hours:02}:{minutes:02}:{:02} UTC", seconds % MINUTE)
}

/// A number of seconds in the largest unit that fits, rounded down.
fn span(seconds: i64) -> String {
    let (count, unit) = if seconds < MINUTE {
        (seconds, "second")
    } else if seconds < HOUR {
        (seconds / MINUTE, "minute")
    } else if seconds < 2 * DAY {
        (seconds / HOUR, "hour")
    } else {
        (seconds / DAY, "day")
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

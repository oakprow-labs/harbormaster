//! What the two pages say about a board, and that no text from a task becomes markup.

mod tasks;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crewlog::{Db, Store, connect};
use harbormaster::{Server, WriterQueue, backup};
use harbormaster_client::{Client, Task};
use harbormaster_dashboard::board::{Board, LastNotes, Snapshot, TaskNote, Trouble, View};
use harbormaster_dashboard::page;
use tasks::{NoteRow, Row, list, open};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::time::{Instant, advance, pause};

/// 14:01:10 UTC.
const NOW: i64 = 1_766_239_270;
const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

fn claimed(id: &str, lease_until: Option<i64>) -> Row<'_> {
    Row {
        state: "claimed",
        owner: Some("agent-1"),
        version: 1,
        lease_until,
        ..open(id)
    }
}

fn in_state<'a>(state: &'a str, id: &'a str) -> Row<'a> {
    Row {
        state,
        owner: Some("agent-1"),
        version: 1,
        ..open(id)
    }
}

/// The tasks as the client reads them; it lets nobody else make one.
async fn read(rows: &[Row<'_>]) -> Vec<Task> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut client = Client::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let answer = async {
        let mut stream = BufReader::new(listener.accept().await.unwrap().0);
        stream.read_line(&mut String::new()).await.unwrap();
        stream.write_all(list(rows).as_bytes()).await.unwrap();
        stream
    };
    tokio::join!(client.list_tasks(None), answer).0.unwrap()
}

fn last_notes(rows: &[Row<'_>]) -> LastNotes {
    let by_task = rows
        .iter()
        .filter_map(|row| {
            let note = row.note?;
            let shown = TaskNote {
                text: note.text.to_owned(),
                author: note.author.to_owned(),
                received_at: note.received_at,
            };
            Some((row.id.to_owned(), shown))
        })
        .collect();
    LastNotes { by_task, all: true }
}

async fn snapshot(rows: &[Row<'_>]) -> Arc<Snapshot> {
    Arc::new(Snapshot {
        tasks: read(rows).await,
        last_notes: Some(last_notes(rows)),
        now: NOW,
        began: Instant::now(),
    })
}

async fn board(rows: &[Row<'_>]) -> String {
    page::board(&View::Current(snapshot(rows).await)).into_string()
}

async fn finished(rows: &[Row<'_>]) -> String {
    page::finished(&View::Current(snapshot(rows).await)).into_string()
}

/// The part of the page under the heading with this id.
#[track_caller]
fn section<'a>(page: &'a str, id: &str) -> &'a str {
    let start = format!("<section id=\"{id}\">");
    let from = page.find(&start).unwrap_or_else(|| panic!("no {id}"));
    let length = page[from..].find("</section>").unwrap();
    &page[from..from + length]
}

/// The ids of the tasks in a part of the page, in order.
fn ids(part: &str) -> Vec<&str> {
    part.split("<code><bdi>")
        .skip(1)
        .map(|rest| rest.split("</bdi>").next().unwrap())
        .collect()
}

/// What a part of the page says of how often each task was changed, in order.
fn times_shown(part: &str) -> Vec<&str> {
    part.split("<td data-label=\"Times changed\"><bdi>")
        .skip(1)
        .map(|rest| rest.split("</bdi>").next().unwrap())
        .collect()
}

/// Everything between `<` and `>`, in order. Text has neither once it is escaped.
fn tags(page: &str) -> Vec<&str> {
    page.split('<')
        .skip(1)
        .map(|rest| rest.split_once('>').expect("a tag without an end").0)
        .collect()
}

/// Checks that every element is closed, in the right order.
#[track_caller]
fn assert_nested(page: &str) {
    let mut open_elements = Vec::new();
    for tag in tags(page) {
        let name = tag.split(' ').next().unwrap();
        match name.strip_prefix('/') {
            Some(name) => assert_eq!(open_elements.pop(), Some(name), "{page}"),
            None if ["!doctype", "meta", "link"].contains(&name) => {}
            None => open_elements.push(name),
        }
    }
    assert!(open_elements.is_empty(), "{open_elements:?}");
}

mod contents {
    use super::*;

    #[tokio::test]
    async fn a_whole_page() {
        let page = board(&[
            Row {
                title: "Fix the build",
                ..claimed("t1", Some(NOW - 5 * MINUTE))
            },
            open("t2"),
        ])
        .await;
        let expected = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="refresh" content="30; url=/">
<title>harbormaster</title>
<link rel="stylesheet" href="/style.css">
</head>
<body>
<h1>harbormaster</h1>
<p>Read at <bdi>14:01:10 UTC</bdi> by the clock of the machine that serves this page. The page loads again every 30 seconds.</p>
<nav>
<a href="#waiting">Waiting on a person: not shown yet</a>
<a href="#stuck">Stuck <bdi>1</bdi></a>
<a href="#working">Working <bdi>0</bdi></a>
<a href="#open">Open <bdi>1</bdi></a>
<a href="#failed">Failed <bdi>0</bdi></a>
<a href="#done">Done <bdi>0</bdi></a>
<a href="/finished">All failed and done tasks</a>
</nav>
<section id="waiting">
<h2>Waiting on a person</h2>
<p>Questions to a person are not shown yet. A task that waits for an answer is in one of the sections below and looks like any other.</p>
</section>
<section id="stuck">
<h2>Stuck <bdi>1</bdi></h2>
<p>The claim has ended or has no end, or nobody holds the task and it was changed <bdi>10</bdi> times or more. Not found yet: a holder who has gone quiet, and a task that has been open for days. This page shows when a task last changed, but does not use that to find old tasks yet.</p>
<table>
<thead><tr><th>Task</th><th>State</th><th>Holder</th><th>Claim ends</th><th>Times changed</th><th>Last changed</th><th>Last note</th></tr></thead>
<tbody>
<tr><td><strong><bdi>Fix the build</bdi></strong> <code><bdi>t1</bdi></code> <span class="badge">claim ended <bdi>5 minutes</bdi> ago</span></td><td data-label="State"><bdi>claimed</bdi></td><td data-label="Holder"><bdi>agent-1</bdi></td><td data-label="Claim ends"><bdi>13:56:10 UTC</bdi></td><td data-label="Times changed"><bdi>1</bdi></td><td data-label="Last changed"><bdi>not known</bdi></td><td data-label="Last note">none</td></tr>
</tbody>
</table>
</section>
<section id="working">
<h2>Working <bdi>0</bdi></h2>
<p>Claimed, and the claim has not ended.</p>
<p>None.</p>
</section>
<section id="open">
<h2>Open <bdi>1</bdi></h2>
<p>Nobody holds these.</p>
<table>
<thead><tr><th>Task</th><th>State</th><th>Holder</th><th>Claim ends</th><th>Times changed</th><th>Last changed</th><th>Last note</th></tr></thead>
<tbody>
<tr><td><strong><bdi>T</bdi></strong> <code><bdi>t2</bdi></code></td><td data-label="State"><bdi>open</bdi></td><td data-label="Holder"></td><td data-label="Claim ends"></td><td data-label="Times changed"><bdi>0</bdi></td><td data-label="Last changed"><bdi>not known</bdi></td><td data-label="Last note">none</td></tr>
</tbody>
</table>
</section>
<section id="failed">
<h2>Failed <bdi>0</bdi></h2>
<p>None.</p>
</section>
<section id="done">
<h2>Done <bdi>0</bdi></h2>
<p>None.</p>
</section>
</body>
</html>
"##;
        assert_eq!(page, expected);
    }

    #[tokio::test]
    async fn each_task_is_in_its_section() {
        let page = board(&[
            in_state("cancelled", "a"),
            in_state("done", "b"),
            in_state("failed", "c"),
            claimed("d", Some(NOW)),
            claimed("e", Some(NOW + 1)),
            claimed("f", None),
            open("g"),
            Row {
                version: 9,
                ..open("h")
            },
            Row {
                version: 10,
                ..open("i")
            },
            Row {
                version: 10,
                ..claimed("j", Some(NOW + 1))
            },
        ])
        .await;
        for (id, expected) in [
            ("stuck", &["d", "f", "i"][..]),
            ("working", &["e", "j"]),
            ("open", &["g", "h"]),
            ("failed", &["c"]),
            ("done", &["b"]),
            ("other", &["a"]),
        ] {
            let part = section(&page, id);
            assert_eq!(ids(part), expected, "{id}");
            let count = format!("<bdi>{}</bdi></h2>", expected.len());
            assert!(part.contains(&count), "{part}");
            let link = format!("<a href=\"#{id}\">");
            let linked = page.split_once(&link).unwrap().1;
            let linked = linked.split_once("</a>").unwrap().0;
            let count = format!(" <bdi>{}</bdi>", expected.len());
            assert!(linked.ends_with(&count), "{linked}");
        }
        assert_eq!(ids(&page).len(), 10);
    }

    #[tokio::test]
    async fn a_state_the_page_does_not_know_is_named() {
        let page = board(&[in_state("cancelled", "a"), in_state("Open", "b")]).await;
        let other = section(&page, "other");
        assert!(other.contains("<h2>Other <bdi>2</bdi></h2>"), "{other}");
        assert!(other.contains("In a state that this page does not know."));
        for state in ["cancelled", "Open"] {
            let cell = format!("<td data-label=\"State\"><bdi>{state}</bdi></td>");
            assert!(other.contains(&cell), "{other}");
        }
    }

    #[tokio::test]
    async fn a_badge_gives_its_reason() {
        for (row, badges) in [
            (open("t"), &[][..]),
            (claimed("t", Some(NOW + 1)), &[]),
            (
                claimed("t", Some(NOW)),
                &["claim ended <bdi>0 seconds</bdi> ago"],
            ),
            (claimed("t", None), &["claim without an end"]),
            (
                Row {
                    version: 12,
                    ..open("t")
                },
                &["passed around: changed <bdi>12</bdi> times"],
            ),
            (
                Row {
                    version: 10,
                    ..claimed("t", Some(NOW + 1))
                },
                &["passed around: changed <bdi>10</bdi> times"],
            ),
            (
                Row {
                    version: 10,
                    ..claimed("t", Some(NOW - DAY))
                },
                &[
                    "claim ended <bdi>24 hours</bdi> ago",
                    "passed around: changed <bdi>10</bdi> times",
                ],
            ),
            (in_state("done", "t"), &[]),
        ] {
            let page = board(&[row]).await;
            let shown: Vec<&str> = page
                .split("<span class=\"badge\">")
                .skip(1)
                .map(|rest| rest.split("</span>").next().unwrap())
                .collect();
            assert_eq!(shown, badges);
        }
    }

    #[tokio::test]
    async fn a_version_that_is_a_time_is_shown_as_not_known() {
        for (version, times, badges) in [
            (999_999_999_999, "999999999999", 1),
            (1_000_000_000_000, "not known", 0),
            (1_000_000_000_001, "not known", 0),
        ] {
            let page = board(&[Row {
                version,
                ..open("t")
            }])
            .await;
            assert_eq!(times_shown(&page), [times]);
            assert_eq!(page.matches("class=\"badge\"").count(), badges, "{version}");
            let page = finished(&[Row {
                version,
                ..in_state("done", "t")
            }])
            .await;
            assert_eq!(times_shown(&page), [times]);
        }
    }

    #[tokio::test]
    async fn a_time_ago_is_rounded_down_in_the_largest_unit_that_fits() {
        for (seconds, words) in [
            (0, "0 seconds"),
            (1, "1 second"),
            (59, "59 seconds"),
            (60, "1 minute"),
            (119, "1 minute"),
            (120, "2 minutes"),
            (HOUR - 1, "59 minutes"),
            (HOUR, "1 hour"),
            (2 * DAY - 1, "47 hours"),
            (2 * DAY, "2 days"),
            (NOW + 1, "20442 days"),
            (i64::MAX, "106751991167300 days"),
        ] {
            let end = NOW.saturating_sub(seconds);
            let page = board(&[claimed("t", Some(end))]).await;
            let badge = format!("claim ended <bdi>{words}</bdi> ago");
            assert!(page.contains(&badge), "{seconds}: {page}");
        }
    }

    #[tokio::test]
    async fn the_last_change_is_shown_as_a_time_ago() {
        for (updated_at, cell) in [
            (Some(NOW), "<bdi>0 seconds ago</bdi>"),
            (Some(NOW - 1), "<bdi>1 second ago</bdi>"),
            (Some(NOW - 59), "<bdi>59 seconds ago</bdi>"),
            (Some(NOW - 5 * MINUTE), "<bdi>5 minutes ago</bdi>"),
            (Some(NOW - HOUR), "<bdi>1 hour ago</bdi>"),
            (Some(NOW - 2 * DAY), "<bdi>2 days ago</bdi>"),
            (Some(NOW + 1), "<bdi>0 seconds ago</bdi>"),
            (Some(i64::MIN), "<bdi>106751991167300 days ago</bdi>"),
            (None, "<bdi>not known</bdi>"),
        ] {
            let row = Row {
                updated_at,
                ..open("t")
            };
            let page = board(&[row]).await;
            assert!(
                page.contains("<th>Last changed</th>"),
                "{updated_at:?}: {page}"
            );
            let cell = format!("<td data-label=\"Last changed\">{cell}</td>");
            assert!(page.contains(&cell), "{updated_at:?}: {cell}: {page}");
            let page = finished(&[Row {
                state: "done",
                ..row
            }])
            .await;
            assert!(
                page.contains("<th>Last changed</th>"),
                "{updated_at:?}: {page}"
            );
            assert!(page.contains(&cell), "{updated_at:?}: {cell}: {page}");
        }
    }

    #[tokio::test]
    async fn the_last_note_is_shown_with_its_author_and_time() {
        for (text, received_at, cell) in [
            (
                "tests pass",
                Some(NOW - 5 * MINUTE),
                "<bdi>tests pass</bdi> <span class=\"by\">by <bdi>ann</bdi>, <bdi>5 minutes</bdi> ago</span>",
            ),
            (
                "tests pass",
                Some(NOW + 1),
                "<bdi>tests pass</bdi> <span class=\"by\">by <bdi>ann</bdi>, <bdi>0 seconds</bdi> ago</span>",
            ),
            (
                "tests pass",
                None,
                "<bdi>tests pass</bdi> <span class=\"by\">by <bdi>ann</bdi>, time not known</span>",
            ),
            (
                " \n",
                None,
                "(no text) <span class=\"by\">by <bdi>ann</bdi>, time not known</span>",
            ),
        ] {
            let with = Row {
                note: Some(NoteRow {
                    text,
                    author: "ann",
                    received_at,
                }),
                ..in_state("done", "with")
            };
            let rows = [with, in_state("done", "without")];
            for page in [board(&rows).await, finished(&rows).await] {
                assert_eq!(page.matches("<th>Last note</th>").count(), 1, "{page}");
                for cell in [cell, "none"] {
                    let cell = format!("<td data-label=\"Last note\">{cell}</td></tr>");
                    assert_eq!(page.matches(&cell).count(), 1, "{cell}: {page}");
                }
            }
        }
    }

    /// "none" only if every note was there to look through.
    #[tokio::test]
    async fn a_note_that_may_have_been_missed_is_not_called_none() {
        let whole = snapshot(&[open("t")]).await;
        let not_all = LastNotes {
            by_task: HashMap::new(),
            all: false,
        };
        for (last_notes, cell) in [
            (Some(not_all), "none in the newest 200 notes"),
            (None, "not known"),
        ] {
            let page = page::board(&View::Current(Arc::new(Snapshot {
                last_notes,
                ..(*whole).clone()
            })));
            let cell = format!("<td data-label=\"Last note\">{cell}</td>");
            assert_eq!(page.as_str().matches(&cell).count(), 1, "{page:?}");
        }
    }

    #[tokio::test]
    async fn the_end_of_a_claim_is_shown_with_the_time_left() {
        for (row, cell) in [
            (
                claimed("t", Some(NOW + 1)),
                "<bdi>14:01:11 UTC, in 1 second</bdi>",
            ),
            (
                claimed("t", Some(NOW + 15 * MINUTE)),
                "<bdi>14:16:10 UTC, in 15 minutes</bdi>",
            ),
            (claimed("t", Some(NOW)), "<bdi>14:01:10 UTC</bdi>"),
            (claimed("t", Some(-1)), "<bdi>23:59:59 UTC</bdi>"),
            (
                claimed("t", Some(i64::MAX)),
                "<bdi>15:30:07 UTC, in 106751991146858 days</bdi>",
            ),
            (claimed("t", Some(i64::MIN)), "<bdi>08:29:52 UTC</bdi>"),
            (claimed("t", None), "<bdi>no end</bdi>"),
            (open("t"), ""),
            (
                Row {
                    lease_until: Some(NOW + 1),
                    ..in_state("paused", "t")
                },
                "<bdi>14:01:11 UTC</bdi>",
            ),
        ] {
            let page = board(&[row]).await;
            let cell = format!("<td data-label=\"Claim ends\">{cell}</td>");
            assert!(page.contains(&cell), "{cell}: {page}");
        }
    }

    #[tokio::test]
    async fn a_task_without_a_title_says_so() {
        for title in ["", " ", "\n\t"] {
            let page = board(&[Row {
                title,
                ..open("t1")
            }])
            .await;
            let cell = "<td><strong>(no title)</strong> <code><bdi>t1</bdi></code></td>";
            assert!(page.contains(cell), "{page}");
        }
    }

    /// The labels are all that names a cell in the phone layout.
    #[tokio::test]
    async fn each_cell_has_the_label_of_its_column() {
        let rows = [claimed("a", None), in_state("failed", "b")];
        for (page, tables) in [(board(&rows).await, 2), (finished(&rows).await, 1)] {
            assert_eq!(page.matches("<table>").count(), tables);
            for table in page.split("<table>").skip(1) {
                let table = table.split("</table>").next().unwrap();
                let heads: Vec<&str> = table
                    .split("<th>")
                    .skip(2)
                    .map(|rest| rest.split("</th>").next().unwrap())
                    .collect();
                let labels: Vec<&str> = table
                    .split("<td data-label=\"")
                    .skip(1)
                    .map(|rest| rest.split('"').next().unwrap())
                    .collect();
                assert_eq!(labels, heads);
            }
        }
    }
}

mod ended {
    use super::*;

    fn many(count: usize) -> Vec<String> {
        (0..count).map(|i| format!("t{i:03}")).collect()
    }

    fn all_in<'a>(state: &'a str, ids: &'a [String]) -> Vec<Row<'a>> {
        ids.iter().map(|id| in_state(state, id)).collect()
    }

    #[tokio::test]
    async fn fifty_done_tasks_are_shown_and_all_are_counted() {
        for (count, first, last, text) in [
            (1, "t000", "t000", "<bdi>1</bdi> of <bdi>1</bdi>"),
            (50, "t049", "t000", "<bdi>50</bdi> of <bdi>50</bdi>"),
            (51, "t050", "t001", "<bdi>50</bdi> of <bdi>51</bdi>"),
        ] {
            let names = many(count);
            let page = board(&all_in("done", &names)).await;
            let part = section(&page, "done");
            let shown = ids(part);
            assert_eq!(shown.len(), count.min(50));
            assert_eq!((shown[0], shown[shown.len() - 1]), (first, last));
            let why = "this page does not sort by when a task ended yet.";
            let not_counted = "\"Times changed\" leaves out the end.";
            let text = format!("<p>{text}, sorted by id, last first; {why} {not_counted}");
            assert!(part.contains(&text), "{part}");
            let link = " <a href=\"/finished\">Show all</a></p>";
            assert_eq!(part.contains(link), count > 50);
            assert!(part.contains(&format!("<h2>Done <bdi>{count}</bdi></h2>")));
        }
    }

    /// Nobody can say which are the newest, so none is left out.
    #[tokio::test]
    async fn all_failed_tasks_are_shown_while_their_times_are_unknown() {
        let names = many(51);
        let page = board(&all_in("failed", &names)).await;
        let part = section(&page, "failed");
        assert_eq!(ids(part).len(), 51);
        assert!(part.contains("<bdi>51</bdi> of <bdi>51</bdi>"), "{part}");
    }

    #[tokio::test]
    async fn the_page_of_finished_tasks_has_all_of_them_and_no_others() {
        let names = many(120);
        let mut rows = all_in("done", &names[..60]);
        rows.extend(all_in("failed", &names[60..]));
        rows.extend([open("x"), claimed("y", None), in_state("cancelled", "z")]);
        let page = finished(&rows).await;
        let reversed = |names: &[String]| names.iter().rev().cloned().collect::<Vec<_>>();
        assert_eq!(ids(section(&page, "done")), reversed(&names[..60]));
        assert_eq!(ids(section(&page, "failed")), reversed(&names[60..]));
        assert_eq!(ids(&page).len(), 120);
        assert!(page.contains("<bdi>60</bdi> of <bdi>60</bdi>"));
        assert!(page.contains("<h2>Failed <bdi>60</bdi></h2>"));
        assert!(page.contains("<nav>\n<a href=\"/\">The whole board</a>\n"));
        assert!(!page.contains("Show all"));
        for id in ["waiting", "stuck", "working", "open", "other"] {
            assert!(!page.contains(&format!("id=\"{id}\"")), "{id}");
        }
    }

    #[tokio::test]
    async fn who_finished_a_task_is_named() {
        let rows = [in_state("done", "t")];
        for page in [board(&rows).await, finished(&rows).await] {
            let cells = "<td data-label=\"Finished by\"><bdi>agent-1</bdi></td>\
                         <td data-label=\"Times changed\"><bdi>1</bdi></td>\
                         <td data-label=\"Last changed\"><bdi>not known</bdi></td>\
                         <td data-label=\"Last note\">none</td></tr>";
            assert!(section(&page, "done").contains(cells), "{page}");
        }
    }
}

mod away {
    use super::*;

    const TROUBLES: [Trouble; 6] = [
        Trouble::Unreachable,
        Trouble::Cut,
        Trouble::Slow,
        Trouble::TooLarge,
        Trouble::Refused,
        Trouble::Wrong,
    ];

    /// The start of the page up to the first paragraph, and what follows it.
    fn around_first_paragraph(page: &str) -> (&str, &str, &str) {
        let (before, rest) = page.split_once("<p").unwrap();
        let (paragraph, after) = rest.split_once("</p>").unwrap();
        (before, paragraph, after)
    }

    #[tokio::test]
    async fn the_last_copy_is_shown_unchanged_under_the_reason_and_its_age() {
        let last = snapshot(&[
            claimed("a", Some(NOW + MINUTE)),
            open("b"),
            in_state("done", "c"),
        ])
        .await;
        pause();
        advance(Duration::from_secs(6 * 60 + 59)).await;
        for write in [page::board, page::finished] {
            let current = write(&View::Current(Arc::clone(&last))).into_string();
            let (before, _, after) = around_first_paragraph(&current);
            for trouble in TROUBLES {
                let view = View::Failed {
                    trouble,
                    last: Some(Arc::clone(&last)),
                };
                let page = write(&view).into_string();
                let banner = format!(
                    " class=\"away\">{}. This is how it looked at <bdi>14:01:10 UTC</bdi>, \
                     <bdi>6 minutes</bdi> ago.",
                    trouble.text()
                );
                assert_eq!(
                    around_first_paragraph(&page),
                    (before, banner.as_str(), after)
                );
            }
        }
    }

    #[test]
    fn without_an_earlier_copy_there_is_only_the_reason() {
        for write in [page::board, page::finished] {
            for trouble in TROUBLES {
                let page = write(&View::Failed {
                    trouble,
                    last: None,
                })
                .into_string();
                assert_nested(&page);
                let (_, banner, after) = around_first_paragraph(&page);
                assert_eq!(
                    banner,
                    format!(" class=\"away\">{}.", trouble.text()).as_str()
                );
                assert_eq!(after, "\n</body>\n</html>\n");
            }
        }
    }

    /// Without a path, the refresh of a page opened at `/#stuck` can be a jump to that
    /// heading, which loads nothing.
    #[tokio::test]
    async fn each_page_names_its_own_path_for_the_refresh() {
        let last = snapshot(&[open("a")]).await;
        let failed = |last| View::Failed {
            trouble: Trouble::Slow,
            last,
        };
        let views = [
            View::Current(Arc::clone(&last)),
            failed(Some(last)),
            failed(None),
        ];
        for view in views {
            let pages = [
                (page::board(&view), "/"),
                (page::finished(&view), "/finished"),
            ];
            for (page, path) in pages {
                let tag = format!("<meta http-equiv=\"refresh\" content=\"30; url={path}\">");
                assert_eq!(page.as_str().matches(&tag).count(), 1, "{path}");
                assert_eq!(page.as_str().matches("http-equiv").count(), 1, "{path}");
            }
        }
    }
}

mod hostile {
    use super::*;

    const HOSTILE: [&str; 10] = [
        "<script>alert(1)</script>",
        "</bdi></td></tr></table><h1>gone",
        "\"><img src=x onerror=alert(1)>",
        "' onmouseover='alert(1)",
        "<!--",
        "]]><style>*{display:none}</style>",
        "&lt;b&gt; &#60;b&#62;",
        "a\0b\u{1b}[2Jc\u{7f}\u{9b}d\r\n\te",
        "\u{202e}abc\u{2066}\u{200f}\u{61c}",
        "<\0script>\u{2028}<\u{202e}/bdi>",
    ];

    /// The same rows with `text` in every field that has text.
    fn rows_with(text: &str) -> Vec<Row<'_>> {
        ["open", "claimed", "done", "failed", text]
            .map(|state| Row {
                id: text,
                title: text,
                state,
                owner: Some(text),
                version: 10,
                lease_until: Some(NOW),
                updated_at: None,
                note: Some(NoteRow {
                    text,
                    author: text,
                    received_at: Some(NOW),
                }),
            })
            .to_vec()
    }

    /// The characters of `text` as they may appear in a page.
    fn escaped(text: &str) -> String {
        text.chars()
            .map(|c| match c {
                '&' => "&amp;".to_owned(),
                '<' => "&lt;".to_owned(),
                '>' => "&gt;".to_owned(),
                '"' => "&quot;".to_owned(),
                '\'' => "&#39;".to_owned(),
                '\r' | '\n' | '\t' | '\u{2028}' => " ".to_owned(),
                '\0' | '\u{1b}' | '\u{7f}' | '\u{9b}' | '\u{61c}' | '\u{200f}' | '\u{202e}'
                | '\u{2066}' => "\u{fffd}".to_owned(),
                c => c.to_string(),
            })
            .collect()
    }

    /// Every tag is one that the page has for harmless text too.
    #[tokio::test]
    async fn no_text_becomes_markup() {
        for (write, texts) in [
            (page::board as fn(&View) -> _, 5 * 5 + 1),
            (page::finished, 2 * 5),
        ] {
            let harmless = write(&View::Current(snapshot(&rows_with("x")).await)).into_string();
            assert_nested(&harmless);
            for text in HOSTILE {
                let view = View::Current(snapshot(&rows_with(text)).await);
                let page = write(&view).into_string();
                assert_eq!(tags(&page), tags(&harmless), "{text:?}");
                let shown = format!("<bdi>{}</bdi>", escaped(text));
                assert_eq!(page.matches(&shown).count(), texts, "{text:?}: {page}");
                for c in page.chars().filter(|&c| c != '\n') {
                    assert!(!c.is_control(), "{c:?}");
                    assert!(!('\u{2028}'..='\u{202e}').contains(&c), "{c:?}");
                    assert!(!('\u{2066}'..='\u{2069}').contains(&c), "{c:?}");
                    assert!(!['\u{61c}', '\u{200e}', '\u{200f}'].contains(&c), "{c:?}");
                }
            }
        }
    }

    #[tokio::test]
    async fn long_text_is_cut_after_its_limit() {
        let text = |length: usize| "é".repeat(length);
        for (limit, start, row) in [
            (
                200,
                "<strong>",
                (|s| Row {
                    title: s,
                    ..open("t")
                }) as fn(&str) -> Row<'_>,
            ),
            (1024, "<code>", |s| open(s)),
            (100, "<td data-label=\"Holder\">", |s| Row {
                owner: Some(s),
                ..open("t")
            }),
            (100, "<td data-label=\"State\">", |s| in_state(s, "t")),
        ] {
            let whole = text(limit);
            let shown = format!("{start}<bdi>{whole}</bdi></");
            assert!(board(&[row(&whole)]).await.contains(&shown), "{start}");
            for length in [limit + 1, 512 * 1024] {
                let page = board(&[row(&text(length))]).await;
                let shown = format!("{start}<bdi>{whole}</bdi>… (cut)</");
                assert!(page.contains(&shown), "{start} {length}");
                assert!(page.len() < 10_000, "{start} {length}");
            }
        }
    }

    #[tokio::test]
    async fn a_long_note_and_a_long_author_are_cut_after_100_characters() {
        for (length, cut) in [(100, ""), (101, "… (cut)"), (512 * 1024, "… (cut)")] {
            let long = "é".repeat(length);
            let page = board(&[Row {
                note: Some(NoteRow {
                    text: &long,
                    author: &long,
                    received_at: None,
                }),
                ..open("t")
            }])
            .await;
            let part = format!("<bdi>{}</bdi>{cut}", "é".repeat(100));
            let cell = format!(
                "<td data-label=\"Last note\">{part} <span class=\"by\">by {part}, time not known</span></td>"
            );
            assert!(page.contains(&cell), "{length}");
            assert!(page.len() < 10_000, "{length}");
        }
    }

    #[tokio::test]
    async fn nothing_from_elsewhere_and_no_script_is_asked_for() {
        let rows = rows_with("x");
        for page in [board(&rows).await, finished(&rows).await] {
            for tag in tags(&page) {
                for forbidden in ["script", "style=", "http:", "https:", "//", " on", "src"] {
                    assert!(!tag.contains(forbidden), "{tag}");
                }
            }
        }
    }
}

/// Boards of every size and mix: each task is on the page once, except done tasks beyond
/// the 50, and the counts are right.
#[tokio::test]
async fn many_boards_leave_no_task_out() {
    let mut seed: u64 = 1;
    let mut random = move |below: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        usize::try_from(seed >> 33).unwrap() % below
    };
    let names: Vec<String> = (0..300).map(|i| format!("t{i:03}")).collect();
    let states = ["open", "claimed", "done", "failed", "cancelled", ""];
    let ends = [None, Some(0), Some(NOW), Some(NOW + 1), Some(i64::MAX)];
    for size in (0..60).chain([150, 300]) {
        let rows: Vec<Row<'_>> = names[..size]
            .iter()
            .map(|id| Row {
                state: states[random(states.len())],
                owner: [None, Some("x")][random(2)],
                version: [0, 9, 10, i64::MAX, i64::MIN][random(5)],
                lease_until: ends[random(ends.len())],
                ..open(id)
            })
            .collect();
        let page = board(&rows).await;
        assert_nested(&page);

        let done = rows.iter().filter(|row| row.state == "done").count();
        let mut shown = ids(&page);
        assert_eq!(shown.len(), size - done.saturating_sub(50));
        shown.sort_unstable();
        shown.dedup();
        assert_eq!(shown.len(), size - done.saturating_sub(50));

        let headings = page.split("<h2>").skip(2);
        let counted: usize = headings
            .map(|rest| {
                let count = rest.split("<bdi>").nth(1).unwrap();
                count.split('<').next().unwrap().parse::<usize>().unwrap()
            })
            .sum();
        assert_eq!(counted, size);

        let failed = rows.iter().filter(|row| row.state == "failed").count();
        let page = finished(&rows).await;
        assert_nested(&page);
        assert_eq!(ids(&page).len(), done + failed);
    }
}

/// The first page about the board in `db`, from a real server.
async fn page_about(db: Db) -> String {
    let server = Server::bind("127.0.0.1:0", WriterQueue::new(Arc::new(db)))
        .await
        .unwrap();
    let addr = server.local_addr();
    tokio::spawn(server.serve());
    let view = Board::new(addr).look().await;
    assert!(matches!(*view, View::Current(_)), "{view:?}");
    page::board(&view).into_string()
}

#[tokio::test]
async fn the_last_notes_come_from_a_real_server() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = i64::try_from(now.as_secs()).unwrap();
    let db = connect("turso://:memory:").await.unwrap();
    db.migrate().await.unwrap();
    for id in ["with", "without"] {
        db.insert_task(id, "work", now).await.unwrap();
    }
    let long = format!("<b>last</b>{}", "é".repeat(400_000));
    for (id, ts, body) in [("b", now - 1, &*long), ("a", now - 2, "earlier")] {
        let note = crewlog::Note::new(id, ts, "ann", "note", body);
        db.insert_note_on_task(&note, "with", now).await.unwrap();
    }
    let note = crewlog::Note::new("c", now, "ann", "note", "on no task");
    db.insert_note(&note, now).await.unwrap();
    let page = page_about(db).await;
    let shown = format!(
        "<td data-label=\"Last note\"><bdi>&lt;b&gt;last&lt;/b&gt;{}</bdi>… (cut) ",
        "é".repeat(89)
    );
    assert_eq!(page.matches(&shown).count(), 1, "{page}");
    let none = "<td data-label=\"Last note\">none</td>";
    assert_eq!(page.matches(none).count(), 1, "{page}");
    assert!(!page.contains("earlier") && !page.contains("on no task"));
}

/// A restore gives each task that is not `done` a version that is a time (ADR 0063).
#[tokio::test]
async fn a_restored_board_calls_no_task_passed_around() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now = i64::try_from(now.as_secs()).unwrap();
    let old = connect("turso://:memory:").await.unwrap();
    old.migrate().await.unwrap();
    for id in ["done", "held", "new", "tossed"] {
        old.insert_task(id, "work", now).await.unwrap();
    }
    for id in ["done", "held"] {
        let claimed = old.claim_task_leased(id, "ann", 0, now, 900).await;
        assert!(claimed.unwrap());
    }
    let done = old.finish_task("done", "ann", 1, now, "done").await;
    assert!(done.unwrap());
    for version in [0, 2, 4, 6, 8] {
        let claimed = old.claim_task_leased("tossed", "ann", version, now, 900);
        assert!(claimed.await.unwrap());
        let released = old.release_task("tossed", "ann", version + 1, now).await;
        assert!(released.unwrap());
    }
    let board = old.snapshot().await.unwrap();
    let page = page_about(old).await;
    assert_eq!(ids(section(&page, "stuck")), ["tossed"]);
    assert_eq!(times_shown(section(&page, "stuck")), ["10"]);
    assert_eq!(page.matches("passed around").count(), 1);

    let file: String = backup::lines(&board, now).map(Result::unwrap).collect();
    let board = backup::read(file.as_bytes()).unwrap().snapshot;
    let new = connect("turso://:memory:").await.unwrap();
    new.restore(&board, now).await.unwrap();
    let page = page_about(new).await;
    for (id, tasks, times) in [
        ("stuck", &[][..], &[][..]),
        ("working", &["held"], &["not known"]),
        ("open", &["new", "tossed"], &["not known", "not known"]),
        ("done", &["done"], &["1"]),
    ] {
        assert_eq!(ids(section(&page, id)), tasks, "{id}");
        assert_eq!(times_shown(section(&page, id)), times, "{id}");
    }
    assert!(!page.contains("class=\"badge\""), "{page}");
}

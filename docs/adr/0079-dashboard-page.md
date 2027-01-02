# 0079. The page shows what the board says today, and says what it cannot show

Status: proposed, 2026-12-23. Adds to [ADR 0070](0070-dashboard-listener.md) and [ADR 0072](0072-dashboard-shared-copy.md).

## Context
The rules in `crates/dashboard` can place and mark each task, but today's `list_tasks` gives only the id, title, state, holder, version and end of claim. When a task last changed, its last note and questions to a person are not there yet.

## Decision
Two pages, written by `page::board` and `page::finished`:

- **`/`** has the sections Waiting on a person, Stuck, Working, Open, Failed and Done, and Other for a state the page does not know, with its name. Each task on the page is in one section, with its badges and the reason for each.
- **`/finished`** has all failed and all done tasks.
- **Failed and Done on `/`:** every failed task and 50 done ones, sorted by id, last first. The page says "50 of 120" and that the order in which they ended is not known. Once times are known, both show the newest 50.
- **What is missing is said once,** in the section it matters to. Waiting on a person says that questions are not shown yet, and gives no count, because "0" would read as "nobody waits". Stuck says that a holder who has gone quiet and a task open for days are not found yet.
- **Text from a task** goes only between tags, through `Html::text`. A title is cut after 200 characters, an id after 1,024 and the rest after 100.
- **Times** are UTC without a date, with the time left or passed beside them where that is known. The page says that the clock is the one of its own machine.
- **Refresh:** a tag in the page loads it again every 30 seconds, also after a failure. The tag names the path, `/` or `/finished`. Without a path it stands for the address the page was opened with. If that is `/#stuck`, as after a click on "Stuck" and F5, the refresh is only a jump to that heading, once, and the page then stays old without a sign (the HTML standard on [the refresh](https://html.spec.whatwg.org/multipage/semantics.html#shared-declarative-refresh-steps) and [the jump](https://html.spec.whatwg.org/multipage/browsing-the-web.html#navigate-fragid-step); [Chromium 159](https://chromium.googlesource.com/chromium/src/+/refs/tags/159.0.8154.112/third_party/blink/renderer/core/loader/http_refresh_scheduler.cc#125)). With the path, the page always loads, and the first refresh takes `#stuck` out of the address.
- **After a failure** the page gives the reason, then the last whole copy unchanged, with its time and age. Without a copy there is only the reason.
- **Status:** 200 with a good read, 503 after a failure, with the page in both cases.
- **One written page for all viewers.** Each page is written once for each read of the board, when somebody asks for it, and all who ask share that copy. The style sheet never causes a read.
- **Phones:** up to 40rem wide, each task is a card, and each value has the name of its column in front. This is CSS only. The names are in fixed attributes, and nothing from a task is.

## Rejected
- "Unknown" badges on every task, which the rules already give. All tasks would have the same two or three, and the real ones would be lost among them. Once some tasks have times and others do not, those without must say so.
- Leaving out Waiting on a person until it works: a reader would not learn that a question can be missed.
- A date with each time: it needs calendar code, and "3 days ago" already says it.
- Times in the reader's own time zone: that needs JavaScript.
- Writing the page for each viewer: with 32 of them that is 32 copies of a long page.

## Consequences
- A task that waits for an answer, or whose holder has gone quiet, looks healthy. The page says so, but only to those who read that line.
- All failed tasks are on the page for good, because no request removes one.
- If the clocks of the page and the server differ, a claim can look ended too early or too late.
- The words that say the order is not known are fixed. They change with the step that brings the times.
- On Linux the clock that gives the age of a copy stops while the machine sleeps ([`clock_gettime(2)`](https://man7.org/linux/man-pages/man2/clock_gettime.2.html), `CLOCK_MONOTONIC`). If the server is still away after a sleep, the age is too low. The time beside it is right.
- A long board costs memory and time. Measured on Linux with a release build and replies near the 16 MiB limit, with both pages opened after each read:

  | Board | Page | Peak memory, 1 read | 90 reads | Reading and writing it |
  |---|---|---|---|---|
  | 78,000 ordinary tasks | 20 MB | 133 MiB | 228 MiB | up to 0.4 s |
  | 202,728 ended claims with short ids, no title and two badges each | 84 MB | 358 MiB | 474 MiB | up to 0.6 s |

  The second is the worst of five kinds tried, not a proven limit. The peak did not grow in the last 40 reads of either. Other viewers of the same read get their page without that work. For most of that time the program answers nobody. Each viewer still being sent an older page keeps that page in memory.
- A page of 84 MB must be read at 280 KB a second to arrive within the 5 minutes of ADR 0070.
- The program now reads the board and serves these pages. So two lines of earlier ADRs no longer hold: that the page is empty and the server is not contacted (ADR 0070), and that the program does not use the shared copy yet (ADR 0072).

Revisit:
- When the server gives change times, notes and questions: fill them in `page::known`, and show the unknown badges of the tasks that have none.
- If the page is too long to load every 30 seconds, make Failed shorter first.
- No browser has opened these pages yet, and no test sees a broken phone layout. The browser test must open `/#stuck` and wait for the refresh, and look at the cards at 360 pixels.

Edit (2026-12-23): a task that was unfinished in a restore has a time as its version ([ADR 0063](0063-backup-file.md)). Its "Times claimed or released" is "not known", and it has no "passed around" badge.

Edit (2026-12-24): the server now says when a task last changed, in `updated_at` ([ADR 0062](0062-times-and-task-columns.md)), and `list_tasks` has it. The page does not read it yet. So its two sentences now say that about the page: under Stuck, and beside Failed and Done, where it said that the order in which they ended is not known.

Edit (2026-12-24): the version also rises when a task is assigned ([ADR 0065](0065-a-task-for-someone-is-kept-for-them.md)). So the page says "Times changed" and "passed around: changed 12 times", where it said "claimed or released". Rejected: "claimed, released or assigned", which would have to change again with the next request that raises the version. A task that was only assigned, 10 times, is now "passed around" too. The end of a task does not raise the version, so under Failed and Done the page says that "Times changed" leaves it out.

Edit (2026-12-25): where the Edit of 2026-12-23 says "a task that was unfinished in a restore", read every task that is not `done`. A restore raises the version of `failed` and `cancelled` tasks too ([ADR 0068](0068-a-task-can-be-cancelled.md)).

Edit (2026-12-29): the page now reads `updated_at` and shows it in a "Last changed" column, as a time ago, or "not known" for a task that has none. It does not use those times to find old tasks under Stuck or to sort Failed and Done yet, so the two sentences still say that.

Edit (2027-01-01): `Html::text` now also replaces characters that show nothing with U+FFFD: zero-width spaces (U+200B, U+FEFF), U+2060 to U+2064, the blank letters U+115F, U+1160, U+3164 and U+FFA0, the blank braille pattern U+2800, the blank signs U+303F, U+13441, U+13442, U+1D159, U+1DA7F and U+1DA80 (the ones that `crates/harbormaster/src/hint.rs` treats as blank), and the tags U+E0000 to U+E007F. A title made only of them looked empty without "(no title)", and two ids that differ only in one of them looked the same. Some ordinary text gets marks too: Khmer words may be separated by U+200B ([W3C, Khmer Layout Requirements](https://www.w3.org/TR/khmr-lreq/)), and U+2800 is the blank cell of braille text, so such titles show marks between words; Egyptian hieroglyphs, SignWriting and music hold a place with the blank signs, which show as marks too. This is accepted because the words stay readable, while either character alone can make a title look empty or two ids look the same. Also rejected: leaving U+200B and U+2800 as they are. Characters that shape the text around them stay, so some texts can still look the same: joiners, variation selectors, the soft hyphen, and the other format controls of a script. Rejected: replacing those too, which would put a mark into ordinary emoji and into Persian, Mongolian and hyphenated words; and keeping each one only beside the characters it shapes, which needs rules for every script. The flags of England, Scotland and Wales are written with tags, so they show as a black flag and marks. A title that has only white space and characters that stay but show nothing alone (what Unicode calls [default ignorable](https://www.unicode.org/Public/15.0.0/ucd/DerivedCoreProperties.txt), such as joiners, variation selectors and the soft hyphen) shows "(no title)"; ids, states and holders made of them are left as they are. Rejected (author's own): marking them in such a title, which would need a second rule for what a mark replaces. Revisit: Khmer or braille titles are used on a board; take the character out of `shows_nothing` in `crates/dashboard/src/html.rs` and its tests, and show "(no title)" for a title made only of it.

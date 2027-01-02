# 205. The dashboard takes last notes from the newest 200

Status: proposed, 2026-12-30. Adds to [ADR 0072](0072-dashboard-shared-copy.md), [ADR 0079](0079-dashboard-page.md) and [ADR 0203](0203-list-the-newest-notes-without-their-bodies.md).

## Context
Each task on the page should show its last note. The server has no request for the last note of every task. The page reads the board as often as every 5 seconds, so what a read asks for must not grow with the notes.

## Decision
- After `list_tasks`, a read sends one `list_recent_notes` with the limit 200, the most that the server gives. The first note of a task in that reply is its last one.
- A task without a note there says "none" only if fewer than 200 notes came. Otherwise it says "none in the newest 200 notes".
- The notes get 2 seconds, and both requests are over within 10. Each reply may be 16 MiB.
- If the notes fail, hang or are too large, the tasks are shown and the column says "not known". A connection with an unread reply is not used again.
- The cell has the first 100 characters of the note, then its author and the time since the server got it. The author is an element of its own on its own line, so a note cannot pass its text off as another author's.

## Decided for the whole feature

This covers the column on the page and the request that gives it every task's last note. The request replaces the limit of 200 in the Decision above, which stays for a server that does not know it.

- **The page** shows the first 100 characters of each task's last note, then its author and the time since the server got it. Whoever can open the page can read them.
- **Request:** `list_last_notes`, in Rust too. No fields. One `NoteSummary` for each task that has a note, newest first. Whoever has their own `Store` must add the method.
- **No limit** in the request: the answer grows with the tasks. Rejected: a limit that applies by itself, which would leave tasks out.
- **Index:** `notes_last_by_task`, made at the start without a new schema number. On Postgres the server's account must own `notes` at that first start, and writes wait while the index is built. Rejected: a numbered schema step.
- **"not known"** if the notes do not come within 2 seconds, and the tasks are shown without them. Rejected: holding the page until they come.
- **No column for when a task was made.** Rejected: a "Created" column.
- **The word "none"** for a task without a note. An empty cell was rejected: it looks like a part of the page that did not load.
- **A server without the request** is asked for the newest 200 notes instead. Rejected: "not known" for every task of such a server.
- **No agent tool.** `task_notes` gives the notes of a task. Rejected: a tool for this request.

## Rejected
- `list_notes` for each task: one request per task in each read, each with every body on that task.
- A search that matches every note: it brings all bodies of the board, up to 16 MiB in each read, and then none.
- Ordering `list_recent_notes` by the server's receipt time, so that a writer's clock cannot hide notes: it changes the answer of that request from the order of ADR 0203, which its tests expect.
- A new request for the last note of each task, for this change; see above. It would leave no task out, but adds to the wire format and to both stores.
- A "Created" column: a task that nobody touched has that time as "Last changed" already.

## Consequences
- On a board with many notes, older tasks do not show theirs. 200 notes with a time far ahead hide all others until someone deletes them by hand.
- The reply does not grow with the board, but the server still goes through every note for it (ADR 0203). With 20,000 notes of 4 KB on Turso, a first read and its page took 1.0 s in a debug build.
- The server cuts bodies, authors and kinds to 200 characters (ADR 0203), so long ones do not make the reply too large.
- A server that hangs on the notes makes each read take up to 2 seconds longer. A board whose notes take longer than that to read has "not known" in the column.
- The server works on after the page has given up on the notes, and holds a thread of the searches for it. In a debug build on Turso with 20,000 notes of 4 KB, a read of the notes after 40 that were given up took 8 s instead of 0.8 s. Pages ask at most every 5 seconds, so this builds up only on a board so large that one such read takes many seconds.

Revisit: if tasks miss their notes in use, or the read is too slow; add a request for the last note of each task, with an index for it. Only `Board::read` changes in the page.

Revisit: if searches wait while somebody looks at the page; after notes that took too long, ask for them again only a minute later. Only `Board` changes.

Edit (2026-12-31): the page now asks for the last note of each task ([ADR 0206](0206-the-last-note-of-each-task.md)). What this record says still holds for a server that does not know that request.

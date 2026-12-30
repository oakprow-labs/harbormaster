# 165. The dashboard takes last notes from the newest 200

Status: proposed, 2026-12-30. Adds to [ADR 0072](0072-dashboard-shared-copy.md), [ADR 0079](0079-dashboard-page.md) and [ADR 0163](0163-list-the-newest-notes-without-their-bodies.md).

## Context
Each task on the page should show its last note. The server has no request for the last note of every task. The page reads the board as often as every 5 seconds, so what a read asks for must not grow with the notes.

## Decision
- After `list_tasks`, a read sends one `list_recent_notes` with the limit 200, the most that the server gives. The first note of a task in that reply is its last one.
- A task without a note there says "none" only if fewer than 200 notes came. Otherwise it says "none in the newest 200 notes".
- Both requests share the 10 seconds. Each reply may be 16 MiB.
- If the notes fail, hang or are too large, the tasks are shown and the column says "not known". A connection with an unread reply is not used again.
- The cell has the first 100 characters of the note, then its author and the time since the server got it. The author is an element of its own on its own line, so a note cannot pass its text off as another author's.

## Rejected
- `list_notes` for each task: one request per task in each read, each with every body on that task.
- A search that matches every note: it brings all bodies of the board, up to 16 MiB in each read, and then none.
- A new request for the last note of each task: it would leave no task out, but adds to the wire format and to both stores.
- A "Created" column: a task that nobody touched has that time as "Last changed" already.

## Consequences
- On a board with many notes, older tasks do not show theirs. 200 notes with a time far ahead hide all others until someone deletes them by hand.
- The reply does not grow with the board, but the server still goes through every note for it (ADR 0163). With 20,000 notes of 4 KB on Turso, a first read and its page took 1.0 s in a debug build.
- Authors are not cut by the server. 30 notes with authors of 900 KB made the reply too large, so the column said "not known" for every task.
- A server that hangs on the notes makes each read take 10 seconds.

Revisit: if tasks miss their notes in use, or the read is too slow; add a request for the last note of each task, with an index for it. Only `Board::read` changes in the page.

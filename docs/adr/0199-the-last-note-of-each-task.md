# 199. The last note of each task

Status: proposed, 2026-12-31. Updates [ADR 0165](0165-the-dashboard-takes-last-notes-from-the-newest-200.md) and adds to [ADR 0163](0163-list-the-newest-notes-without-their-bodies.md) and [ADR 0151](0151-index-the-unfinished-tasks-by-repo.md).

## Context
The dashboard took each task's last note from the newest 200 notes of the board. Older tasks missed theirs, and the read went through every note. The server had no request for the last note of each task.

## Decision
- **Request:** `list_last_notes` takes no fields and refuses a field it does not know. It answers `{"notes":[...]}` with one `NoteSummary` for each task that has a note, in the same form as `list_recent_notes`: the first 200 characters of the body, author and kind, and the body's length in bytes.
- **Which note:** the last note of a task is the first one for its task by `ts` descending, then by id in the order of its bytes, as in `list_recent_notes`. The list of tasks is newest first by `ts`, then id. A task without notes is left out, and so is a note without a task.
- **Index:** `migrate` makes `notes_last_by_task` on `notes (task, ts DESC, id DESC) WHERE task IS NOT NULL` on Turso, and with `id COLLATE "C" DESC` on Postgres. It is made like the indexes of ADR 0151, not as a schema step, so the schema number stays 7 and an older build still opens the database. An index whose table is missing is left alone.
- **Read:** the query starts from `tasks`, and for each task a subquery seeks the first row of its index with `LIMIT 1`. The time is in the number of tasks and the height of the index, not the number of notes; memory is one summary per task. On Turso it runs on the list threads, on Postgres it gives way every 128 rows.
- **Wire and Rust:** the client has `list_last_notes()`, and `crewlog` has `Store::list_last_notes()`. No existing request, reply or field changes, so older clients and servers keep working.
- **Dashboard:** a read sends `list_last_notes`. If an older server answers `bad request: unknown variant `list_last_notes``, it sends `list_recent_notes` with limit 200 as before, within the same 2 seconds. Against a server that knows the new request, the notes are all of them, so a task without one says `none`; the older `none in the newest 200 notes` remains only for the fallback.

## Breaks
- A Rust implementation of `Store` outside this repository must add `list_last_notes`.
- The first start after the upgrade builds the index, and each new note on a task writes one index entry. A note without a task is not in it.
- The changelog of the next release has to name the new request and the new `Store` method.

## Rejected
- Keeping `list_recent_notes` with a larger limit: the time and the reply would still grow with the notes, and older tasks would still miss theirs.
- One `list_notes` per task: one request per task, each returning every body of that task.
- A window function or `GROUP BY` over `notes`: it reads every note of the board to find the last one of each task.
- Making the index a numbered schema step: an older build would refuse the database for an index it does not need to know.
- Storing the last note of a task in the task row: writes from an older build would leave it wrong, and every note write would change the task.

## Consequences
- On a board with many notes and few tasks, the dashboard no longer loses older tasks' notes and the read does not grow with the notes. Against an older server the fallback still behaves as ADR 0165 describes.
- Notes with `task IS NULL` are not indexed by `notes_last_by_task`, so the index does not grow with plain notes. The request does not return them.
- The migration builds the index once, and writes of notes on tasks do a little more work.
- Tests: the `Store` contract on Turso, MVCC and Postgres (`last_notes_are_one_per_task_newest_first`), the server request in `harbormaster/tests/server.rs`, the client in `client/tests/client.rs` and `client/tests/wire.rs`, the dashboard fallback and new reply in `dashboard/tests/board.rs`, the real server in `dashboard/tests/page.rs`, and timing on a small and a big board in `crewlog/tests/big_board.rs`. On Turso a debug build read the last notes of 10 tasks in about 2.6 ms with 10 notes and 4.6 ms with 5,000 notes of 2 KiB; MVCC took about 2.9 ms and 5.4 ms. Postgres was not available for that timing run here.

Revisit: if tasks grow to many thousands and the read is too slow; the outer query sorts the last notes of all tasks, which could be avoided if the order by task id is enough.

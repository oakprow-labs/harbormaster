# 9004. The last note of each task

Status: proposed, 2026-12-31. Updates [ADR 9003](9003-the-dashboard-takes-last-notes-from-the-newest-200.md), and adds to [ADR 0151](0151-index-the-unfinished-tasks-by-repo.md) and [ADR 9001](9001-list-the-newest-notes-without-their-bodies.md).

## Context
The dashboard took the last note of each task from the newest 200 notes of the board. On a board with more notes, older tasks did not show theirs, and on Turso the server went through every note for each read. No request gave the last note of each task.

## Decision
- **Request:** `list_last_notes` takes no fields and refuses one it does not know. It answers `{"notes":[...]}` with one `NoteSummary` for each task that has a note, as `list_recent_notes` gives them: the first 200 characters of the body, the author and the kind, and the length of the body in bytes.
- **Which note:** the one with the latest `ts`, and of those of one second the one with the highest id in the order of its bytes. The list is in the same order, the newest first. A task without a note is not in it, and neither is a note without a task.
- **No limit:** the reply has at most one short note for each task. It grows with the tasks, as the reply of `list_tasks` does, which has no limit either and which whoever shows these notes reads as well. A limit would leave tasks out again, which is what this request is there to end.
- **Index:** `migrate` makes `notes_last_by_task`, on `notes (task, ts DESC, id DESC) WHERE task IS NOT NULL`, as it makes the one of ADR 0151. It is no schema step: the schema number stays the same, and an older build with that number still opens the database. An index whose table is missing is not made.
- **On Postgres the index has the first 256 characters of `task` and `id`.** One entry of an index has room for 2,704 bytes. Two new ids of 1,024 bytes fit, but a database from before [ADR 0060](0060-refusal-codes-and-portable-text.md) can have longer ones, and `migrate` would then fail and the server not start. The query orders by the start of the id and then by the whole id, which is the same order.
- **Read:** for each task, the index gives its last note. Turso reads the whole body of that note, to cut it and to count its bytes, so the read runs on the threads of the searches (ADR 0089), and the store sorts the short forms itself: an `ORDER BY` would hold every whole body until the end. Postgres cuts before it sorts, and gives way every 128 rows.
- **Dashboard:** a read asks for `list_last_notes`. If the server answers that it does not know the request, it asks for the newest 200 notes as before, within the same 2 seconds. Only then can a cell say "none in the newest 200 notes".
- **No tool in the MCP server:** a session that works on a task reads the notes of that task (`task_notes`).

## Breaks
- Whoever has their own `Store` in Rust must add `list_last_notes`.
- No request, reply or table that was there changes. The changelog of the next release has to name the request, the method and the index.
- The release notes have to say that on Postgres the server's account must own the `notes` table at the first start.

## Rejected
- A larger limit for `list_recent_notes`: the server still goes through every note, and older tasks still miss theirs.
- `list_notes` for each task: one request per task, each with every body on it.
- `GROUP BY` or a window over `notes`: it reads every note of the board.
- The last note in the row of its task: an older build that writes would leave it wrong, and every note would change its task.
- A numbered schema step for the index: older builds would refuse the database for an index that does them no harm.
- A hash of `task` in the index on Postgres: it would do as well, but whoever reads the index cannot see what it is by.

## Consequences
- Every task shows its last note, however many notes there are. A note with a `ts` far ahead stays the last one of its task for good, and no longer hides those of other tasks.
- The first start after an upgrade builds the index, and writes wait meanwhile. On Postgres the role that runs `migrate` must own `notes` that one time. Each new note on a task writes one entry more.
- `list_notes` uses the index on Turso too, and no longer reads every note of the board.
- On Turso the time grows with the length of the last notes. In a debug build, 1,000 tasks whose last notes had 1 MB each took about 2.8 s (2.7 s with MVCC), so the page then says "not known". With 100,000 notes of 4 KB on 100 tasks it took about 10 ms, and `list_recent_notes` about 2 s. With 5,000 tasks and 100,000 notes it took about 0.45 s (1.15 s with MVCC). Postgres took about 10 ms, 3 ms and 0.2 s.
- Memory grows with the tasks, by at most three times 200 characters and two ids each. A server holds the whole list until a slow reader has taken it, as with `list_tasks`.
- The dashboard reads at most 16 MiB of notes. With short ids and ASCII text of 200 characters that is about 45,000 tasks with notes. On a larger board the whole column says "not known", where it had the newest 200 before.

Tests: the contract of the stores on Turso, MVCC and Postgres (`last_notes_are_one_per_task_newest_first`); `crewlog/tests/big_board.rs` for a database without the index, for old long ids and for two callers while notes are written; the plan of the query in `turso_store.rs` and `pg_store.rs`; the request in `harbormaster/tests/server.rs`; the client in `client/tests/client.rs` and `client/tests/wire.rs`; the page with a new, an older and a real server in `dashboard/tests/board.rs` and `dashboard/tests/page.rs`.

Sources: [PostgreSQL, B-tree indexes](https://www.postgresql.org/docs/18/btree.html), for the longest entry; [indexes on expressions](https://www.postgresql.org/docs/18/indexes-expressional.html).

Revisit: if a board has so many tasks that the column says "not known"; add an optional `limit` to the request and ask for as many as fit. No field that is there changes.

Revisit: if long last notes make the read slow on Turso; keep the length of a body in a column, which is a schema step.

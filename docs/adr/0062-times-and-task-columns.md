# 0062. Times on tasks and notes, and the columns for a brief

Status: proposed, 2026-12-22.

## Context
Nothing on the board says when a task was finished or how long it has been held. A note has only `ts`, the time its writer sent, and writers' clocks differ. A note written under a claim forgets which task that was. None of this can be filled in later, so a backup or a view of the board would lack it for ever.

## Decision
Schema number 2 adds columns that can be NULL and are NULL on older rows:
- `tasks`: `repo`, `assignee`, `created_by`, `created_at`, `updated_at`, `brief`.
- `notes`: `task`, `received_at`.

The rules:
- `created_at` and `updated_at` are the same when a task is made. A claim, takeover, release or finish (`done` or `failed`) sets `updated_at`. A renewal does not: it would hide since when a task has been held.
- `received_at` is when the note first arrived. A retry does not move it. `ts` stays the writer's.
- A fenced note stores the task it was fenced on. A plain note has none.
- The store takes each time from its caller and never reads a clock (ADR 0019). The server uses its own clock; no request can set a time or a note's task.
- Replies carry every new field, null when unknown. `list_tasks` leaves `brief` out, because a brief can be long. No reply loses a field, so an older client reads them all as before.
- `repo`, `assignee`, `created_by` and `brief` are stored and shown, but nothing writes them yet. They come in this step so that a database is upgraded once.

On Turso, which cannot add a column "if not exists", `migrate` skips a column that is already there. So an upgrade that was cut off can be completed, and two stores in one program can upgrade one file together. A store that finds the file busy at all 8 attempts of a statement (about 0.6 seconds of waiting) gets `Error::Busy`, as for any write. No row is lost, and calling `migrate` again completes the upgrade.

A server does not meet this. Turso locks the file for one process, on Linux, macOS and Windows alike, so a second server or another program that uses Turso is refused when it opens the file, before any upgrade: "Failed locking file ... File is locked by another process", exit 1.

## Breaks
In Rust, `insert_task` and `insert_note` take `now` as a last argument, in `Store`, `Db`, `TursoStore`, `PgStore` and `WriterQueue`. Callers and other `Store` implementations get a compile error. The client library's methods and every request are unchanged. `0.2.0-alpha.1` and older must not open an upgraded database (ADR 0059).

## Rejected
- Leaving `insert_note` as it was and reading the time from `Note`: a caller that forgets it compiles, and stores notes without a time.
- The database's own clock: a test could not choose the second, and the two backends would differ.
- `ts` set by the server: it would drop what the writer said, and change what older clients read.
- `updated_at` set by renewals too: a holder that only renews would look busy.
- A longer wait for a busy file in `migrate`: only a program that opens one file as several stores can need it, a slow disk can outlast any limit, and calling `migrate` again is safe.
- A foreign key from `notes.task` to `tasks`: Postgres enforces it and Turso by default does not.

## Consequences
- If the server's clock is set back, a later change can carry an earlier time.
- A view of the board can compare all notes by one clock. A backup must carry every column of both tables.

Tests: the contract in `crewlog/tests/common/mod.rs` on Turso, MVCC and Postgres; `crewlog/tests/schema_version.rs` for older databases; `harbormaster/tests/server.rs` and `client/tests/wire.rs` for older clients and servers.

Revisit: an index on `notes.task` or `received_at`, if reading by them becomes slow. That needs no new column.

Edit (2026-12-24): `assign_task` sets `updated_at` too ([ADR 0065](0065-a-task-for-someone-is-kept-for-them.md)).

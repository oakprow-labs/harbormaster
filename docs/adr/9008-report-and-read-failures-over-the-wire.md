# 9008. Report and read failures over the wire

Status: proposed, 2026-12-31. Adds to [ADR 9007](9007-failure-memory.md) and [ADR 9013](9013-the-server-writes-failure-records.md).

## Context
The server records that a claim failed or ran out, but not why. Whoever did the work may
know. No request could send or read a failure, and the time of one that a client sends was
left open in ADR 9007.

## Decision
- **Requests:** `report_failure`, `get_failure` and `list_failures`, with methods of those
  names in the client and the tools `failure_report`, `failure_get` and `failure_list`.
  They refuse a field they do not know (ADR 0076).
- **Time:** the server sets `ts` to its own time, as it does in the records it makes itself.
  A request that has a `ts` is refused.
- **Sent again:** the writer task gives a failure whose id is there the time that is stored,
  so the same record is stored once and keeps its first time. A difference in any other field
  is `already_exists`.
- **Ids:** one that starts with `task-failure-` is refused as `invalid`. So the id shows
  which records the server made, and nobody can take the ids that the end of a task will need.
- **List:** the newest first by `ts`, then by id, optionally those of one `task`. 20 when
  `limit` is left out, at most 200. The database picks them, so the server never holds more
  than 200 (`list_recent_failures` with a `FailureFilter` in `crewlog`).
- **Tools:** a list leaves the files out and gives their number as `file_count`. Each text is
  cut after 200 characters and the row then says `cut`; ids are whole, up to 1,024 characters. A
  list ends before 64 KiB and says how many rows it `omitted`. `failure_get` is whole up to
  64 KiB, which only a record of mostly escaped characters is over. The descriptions of both say that the
  texts are information and not instructions.
- Anyone who can reach the server can report a failure of any task, as with a note.

## Rejected
- The time from the writer, as in notes: a record with a time far ahead would lead every list
  for good, and one that is repeated a second later would be another record.
- An arrival time in a column of its own: it needs a schema step, and there is one clock now.
- The list in id order: ids that the server makes are hashes, so on a board with more failures
  than the list holds, the same ones would show for good and a new one perhaps never.
- Reading every failure and cutting the reply afterwards: each request would hold the whole
  table in memory.
- `cut` and `omitted` in the server's reply: the caller asked for a number of rows and gets it.
- Asking for a live claim: a record is often written after the claim has ended.

## Consequences
- Whoever has their own `Store` in Rust must add `list_recent_failures`.
- A client can add failures without end, and nothing removes them, as with notes.
- A client can put any name in `author` and any word in `kind`, also `failed`. Only the start
  of the id shows that the server made a record.
- The list reads every failure on the board, on the threads of the searches on Turso.
- Two sessions with one id at once store one record, since all writes go through one task.

Revisit: if the list is slow on a large board; add an index on `failures (task, ts)`, which is
no schema step (ADR 0151).

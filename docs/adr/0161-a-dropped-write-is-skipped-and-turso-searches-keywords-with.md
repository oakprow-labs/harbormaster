# 161. A dropped write is skipped, and Turso searches keywords with instr

Status: accepted, 2026-12-29. Adds to [ADR 0008](0008-minimal-server.md), [ADR 0011](0011-note-search.md), [ADR 0060](0060-refusal-codes-and-portable-text.md) and [ADR 0084](0084-new-mvcc-database-under-another-name.md), each of which has an Edit paragraph with the details.

## Context

A claim whose Rust caller had stopped waiting was still made, so the task stayed taken until the lease ended. On Turso, a keyword search refused a keyword of about 50,000 bytes or more, and missed text after U+0000 in an old note. Opening some damaged plain files panicked.

## Decision

- `WriterQueue` skips a write whose future was dropped while it waited in the queue, for every kind of write. A write that has begun runs to its end, on both backends.
- On Turso, `search_notes` uses `instr` in place of `LIKE`. `search_notes_pattern` and Postgres do not change.
- A panic of Turso while it opens a plain file is the same `cannot open <path>` error as other failures to open.

## Rejected

- Cancelling a write that has begun: it would be safe on Turso only and give the backends different rules.
- Our own `LIKE` in Rust for long patterns and old notes: it would have to agree with the database's for ever, and is slower.
- The advice to delete the files, for a damaged plain file: it may hold notes. The author's own.

## Consequences

- A Rust program that starts a write and drops it, expecting it to be made, loses it if it was still waiting. The server waits for every answer and does not change.
- The two backends search keywords with different SQL. The results differ only in the folding of non-ASCII letters, as before.
- A pattern still reads an old note only up to U+0000, and a pattern over 50,000 bytes is still refused on Turso.

Revisit: if a caller needs a write to be made after it has gone, it can run the write on a task of its own; a change in the queue would be a few lines in `answer`. If long near-matching keywords are slow on Postgres, `strpos` in its `search_notes`.

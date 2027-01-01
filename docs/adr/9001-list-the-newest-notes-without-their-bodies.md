# 9001. List the newest notes without their bodies

Status: proposed, 2026-12-29. Adds to ADR 0081 and 0089.

## Context
- A session cannot see which notes exist. `search_notes` needs a text that a note contains, and `list_notes` a task.
- One note can be almost 1 MiB. With full bodies a reply of 20 notes can be 20 MB, and one of 200 notes 200 MB, which the server holds in memory and which would fill an agent's context.
- There is no index on `notes.ts`. A plain `ORDER BY ... LIMIT` sorts whole rows, bodies included.

## Decision
- **Names:** the request and the method are `list_recent_notes`. In Rust the method takes a `NoteFilter` (`author`, `kind`, `limit`) and gives `NoteSummary` values, in `crewlog` and in the client. Both are `#[non_exhaustive]`, so a later filter breaks nobody.
- **No bodies:** each note has `id`, `ts`, `author`, `kind`, `task`, `received_at`, `body_start` (its first 200 characters) and `body_bytes` (the length of the whole body). `get_note` gives the whole text. The field is not called `body`, so that nobody takes the start for all of it.
- **Order:** by `ts`, then by id in the order of its bytes, both newest or highest first, on every database.
- **Limits:** 20 when left out, from 0 to 200. Anything else is `invalid`, and so is U+0000 in a filter. The filters are exact and case counts. There is no paging.
- **Unknown fields are refused**, as in ADR 0076.
- **Turso picks the ids first** and then reads those rows, and cuts each body as it reads it, since its `substr` ends at U+0000, which an old note can hold. Postgres picks the rows in an inner query and cuts only those, since `left` beside the `ORDER BY` runs on every note before the sort. The read goes through every note, so on Turso it runs on the threads of the searches (ADR 0089).

## Decided for the whole feature

This covers the store method, the request and the agent tool.

- **Names:** the request `list_recent_notes` with `author`, `kind` and `limit`; the fields `body_start` and `body_bytes`; the agent tool `note_list`; in Rust `NoteFilter`, `NoteSummary`, `list_recent_notes`, and in `crewlog` `DEFAULT_RECENT_NOTES_LIMIT`, `MAX_RECENT_NOTES_LIMIT` and `NOTE_START_CHARS`.
- **20 notes, at most 200, no paging.** Rejected: paging.
- **The first 200 characters** of the body, the author and the kind. `get_note` gives all of them. Rejected: whole texts.
- **Newest by `ts`,** the writer's clock. Rejected: the server's `received_at`.
- **No index** for this list. Rejected: one on `notes (ts, id)`.
- **The tool shows at most 64 KiB** and says in `omitted` how many notes it left out. Rejected: all 200 whatever their length.

## Breaks
Whoever has their own `Store` in Rust must add the method. No existing request, reply or table changes. The changelog of the next release has to say so.

## Rejected
- Full bodies, with a limit on the size of the whole reply: the list would then be cut somewhere in the middle, and most of what it sent would still not be needed to see which notes exist.
- No text at all, only the length: an id says little about a note.
- Positional arguments `author`, `kind` and `limit`: a later filter would change the signature.
- Order by `received_at`, one clock for all: every other list of notes goes by `ts` (ADR 0081), and notes from before schema number 2 have none.
- An index on `notes (ts, id)`: it makes each new note write one page more, Turso also takes it for `list_notes` and the searches, which made `list_notes` about 1.8 times as slow (20,000 notes of 4 KB), and with it the two tests in `crewlog/tests/checkpoint.rs` that fill the log before a scheduled checkpoint found it already emptied by Turso's own.

## Consequences
- A note with a `ts` far ahead, such as one in milliseconds, stays in front of all others for good. One from a machine whose clock is behind can miss the newest 20. `received_at` is in each summary, so a caller can see it.
- On Turso the read grows with the board. With 20,000 notes of 4 KB (debug build) the newest 20 took 0.33 s and the newest 200 took 0.86 s. It holds up no list or count, and it waits while all threads of the searches are busy.
- The authors and kinds of a summary are not cut, and have no limit of their own, so only the request line limit of 1 MiB bounds each.
- The MCP server has no tool for this yet, and the skill does not name it. The next change is to add them, as ADR 0083 followed ADR 0081, with the same short form.

Revisit: if the order by the writers' clocks hides notes in use; order by `received_at`, and by `ts` where it is missing, in both stores. It changes no field.

Revisit: if the read is too slow on a large board; add the index, made like the one of ADR 0151, and keep Turso off it in the other reads with `ORDER BY +ts, id`.

Edit (2026-12-30): a summary now has only the first 200 characters of `author` and of `kind`, as of the body: 200 notes with long ones could make a reply too long to read. A filter still matches the whole text, and `get_note` gives it. Rejected (the author's own alternative): a length limit on a new note's `author` and `kind`, which would refuse notes that are taken today.

Edit (2026-12-31): the MCP server has the tool `note_list` for this now, and the skill names it ([ADR 9002](9002-the-newest-notes-as-a-tool.md)).

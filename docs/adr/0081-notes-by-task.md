# 0081. Put a note on a task, and read a task's notes

Status: proposed, 2026-12-23.

## Context
- A note written under a claim stores its task since [ADR 0062](0062-times-and-task-columns.md), but nothing reads notes by task. `search_notes` looks only at the text. Whoever takes over from a crashed worker finds its notes only if they happen to contain the task's id.
- Only the holder of a claim can tie a note to a task ([ADR 0044](0044-fenced-notes.md)). A brief never changes ([ADR 0071](0071-create-a-task-with-its-brief.md)), so a lead who has to correct one cannot reach whoever takes the task.

## Decision
Two operations in `Store`, on both backends.

**`insert_note_on_task(&Note, task_id, now) -> Result<(), Error>`** appends a note that belongs to the task.
- It needs no claim, and the task can be in any state. The task does not change.
- If there is no such task, it is refused with the new code word `no_such_task` ([ADR 0060](0060-refusal-codes-and-portable-text.md)) and nothing is written.
- An id that is there already is accepted and changes nothing, as in `insert_note` and `insert_note_fenced`. That note stays as it was, also if it belongs to another task or to none.
- U+0000 in `task_id` is `invalid`, because the id is stored with the note.

**`list_notes(task_id) -> Result<Vec<Note>, Error>`** gives every note of that task, by `ts`, then `id`. A task without notes and one that does not exist give none.

One statement checks the task and writes the note: `INSERT ... SELECT ... WHERE EXISTS ... ON CONFLICT (id) DO NOTHING` ([Postgres](https://www.postgresql.org/docs/18/sql-insert.html); Turso takes the [SQLite](https://sqlite.org/lang_upsert.html) form). If it adds no row, a second statement looks for the note. If the note is there, the call succeeds, otherwise it is `no_such_task`. Looking for the task instead would be wrong: a task made between the two statements would turn a note that was not written into a success.

## Breaks
Whoever has their own `Store` in Rust must add the two methods. No request, reply or table changes: the server and the client get both operations in the next change.

## Rejected
- Letting `insert_note` store the `task` that a caller puts in its `Note`: it is ignored today, and nothing would check that the task exists.
- Finding a task's notes by its id in their text: it misses some and finds others.
- Writing the note without checking the task: nobody would read a note on a misspelled id.
- An error for an id that has another note: the other two ways to write a note accept it, and one rule for all three is easier to use. It cannot be added later without breaking callers.
- An error from `list_notes` for a task that does not exist: `get_task` gives `None` and a search finds nothing. Reads say what is there.
- Order by `received_at`, one clock for all: every other list of notes goes by `ts`. The notes have both.

## Consequences
- A note's `task` no longer says that its writer held the claim. Whoever takes the newest note on a task as a sign that its holder is alive must compare `author` with `owner`.
- Notes from before schema number 2 have no task and are not listed.
- `list_notes` reads the whole `notes` table, as a search does, and has no limit.

Tests: the contract in `crewlog/tests/common/mod.rs` on Turso, MVCC and Postgres; notes that arrive together with their task in `crewlog/tests/claim_races.rs`.

Revisit: an index on `notes.task`, if `list_notes` becomes slow on a large board. That needs no new column.

Edit (2026-12-23): on the wire, in the server and the client. This is the next change named under Breaks, and no existing request, reply or table changes.
- `insert_note_on_task {id, ts, author, kind, body, task}` answers `{"ok": true}`, or `{"error":"there is no task t9","code":"no_such_task"}`.
- `list_notes {task}` answers `{"notes": [...]}`, with the same fields for each note as `get_note`.
- Both refuse a field they do not know ([ADR 0076](0076-create-task-refuses-unknown-fields.md)). Whoever adds `owner` and `version` to `insert_note_on_task`, and so expects the check of `insert_note_fenced`, gets an error and not an unchecked note.
- A server without them answers `unknown variant` and writes nothing. The client returns that as an error and does not try `insert_note`, which would lose the task.

Edit (2026-12-23): rejected for the requests on the wire:
- An optional `task` in the request `insert_note`: an older server ignores it and answers `ok`, and the note has no task.

Edit (2026-12-23): consequences of the requests on the wire:
- The reply to `list_notes` has no limit either.
- Anyone who can reach the server can put a note on any task. There is no authentication yet, and an author is only what the caller says.
- The MCP tools do not use the two requests yet.

Edit (2026-12-23): tests for the requests on the wire: `harbormaster/tests/server.rs`, `harbormaster/tests/queue.rs`, `client/tests/client.rs` and `client/tests/wire.rs`.

Edit (2026-12-23): the MCP tools use the two requests since [ADR 0083](0083-a-tasks-notes-in-the-mcp-tools.md).

Edit (2026-12-24): the text of `no_such_task` stays short, because the id was only looked for and can be as long as a request. It shows the first 100 characters and then the length, as in `there is no task xxx... (5000 bytes)`. An id that is empty, or has a space, a quotation mark, a backslash or a character that does not show, is in quotes, written as in a Rust string. The code and the text for an ordinary id, `there is no task t9`, are as before. The MCP server shows the id by the same rule when it says that the caller `holds no live claim on` a task, for the same reason. Rejected: refusing a long id as `invalid`, which would change the code that a client gets.

Edit (2026-12-30): every refusal of the MCP tools that names a task, a note or the holder of a claim now shows it by this rule. A task's id and a holder's name are chosen by other clients, and a line end in one would read as text of the tool. So are the name of a tool, a method or an argument that the MCP server does not know.

Edit (2027-01-01): on Turso `list_notes` no longer reads the whole `notes` table. It searches the index `notes_last_by_task` ([ADR 0206](0206-the-last-note-of-each-task.md)) for the notes of its task, so the index that Revisit asks for is there. It still has no limit.

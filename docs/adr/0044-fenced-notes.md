# 0044. Fenced notes

Status: accepted, 2026-12-21. Part of the fencing GP approved (cross-session message, 2026-12-21).

## Context
ADR 0043 fences the writes that end a claim. A partitioned agent can still keep appending notes about work it no longer owns, and those notes read as current.

## Decision
`insert_note_fenced(note, task_id, owner, version, now)` writes the note only while `owner` holds a live claim on `task_id` at `version` (the rules of `finish_task`). The check and the insert are one SQL statement (`INSERT ... SELECT ... WHERE EXISTS`), so nothing can change between them even without the server's single writer. It returns false and writes nothing otherwise. Plain `insert_note` is unchanged: notes with no task need no claim.

A repeated id is accepted and changes nothing, so a retry after a lost reply is safe (ADR 0035's rule for notes). A stale holder that repeats an id already stored also gets true; it learns nothing and writes nothing.

Wire: a separate op `insert_note_fenced` with `task`, `owner`, `version`, replying `{"written": bool}`. Rejected: optional fields on `insert_note`, because the reply would have to carry two meanings and an old server would silently ignore the fields and write unfenced. A new op fails loudly on a server that lacks it.

MCP: `note_add` takes optional `task` and `version`; with `task`, `version` is required and the author is the owner. Rejected: always fencing when the author holds a claim, which the server cannot know.

## Consequences
One new `Store` method, wire op, client method. No migration. Revisit: fenced writes for other kinds of record, if the graph layer adds links.

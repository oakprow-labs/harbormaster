# 0083. A task's notes in the MCP tools

Status: proposed, 2026-12-23.

## Context
- The server can put a note on a task and list a task's notes ([ADR 0081](0081-notes-by-task.md)), but the MCP tools do not use that. A session that takes a task over from a crashed one is not told so, and does not hear that there are notes.
- A correction to a brief is a note with the task's id in its text ([ADR 0080](0080-briefs-names-and-filters-in-the-mcp-tools.md)). Whoever claims the task has to think of searching for it.

## Decision
**`task_notes {id}`** answers `{"notes": [...]}` in the server's order, with the same fields for each note as `note_get`. An id that is not on the board is an error, `no task t9`. The server gives an empty list for it, so on an empty list the MCP server also asks for the task.

**`note_add`** takes `about`, a task's id, and then sends `insert_note_on_task`. No claim is needed. `about` together with `task` or `version` is an error and nothing is sent. `task` without `version` is still refused, as before ([ADR 0044](0044-fenced-notes.md)).

**Both refuse an argument they do not know**, for the reason in ADR 0080: with `task_id` in place of `about` the note would be on no task, and nobody would notice.

**The reply to `task_claim`** has two new fields:
- `taken_over`: true if the task was claimed before and that claim had run out;
- `notes`: how many notes are on the task, or null if they could not be counted.

The MCP server asks for the notes once the claim is granted. Whatever happens to that request, the claim is reported, because nothing else tells the session its version. So the count has a limit of its own: 5 seconds, and never past the 30 seconds of the whole call ([ADR 0055](0055-mcp-without-a-server.md)). If no answer comes, the connection is dropped and the next call opens a new one ([ADR 0034](0034-client-is-poisoned-by-an-interrupted-call.md)).

**With a server from before ADR 0081**, `task_notes` and `about` say to upgrade the server, no note is written, and `notes` in a claim's reply is null.

**The skill** says to read the notes unless their number is 0, to leave a `handoff` note before a long step and before giving a task back, and to put a correction on the task with `about`.

## Breaks
`note_add` refuses an argument it does not know. The reply to `task_claim` only gains fields.

## Rejected
- `task` without `version` as the way to put a note on a task: an agent that forgets the version is refused today. Its note would then be written without the check on its claim, and it would not know.
- A plain note when the server does not know `insert_note_on_task`: the note would be on no task.
- The notes themselves in the reply to a claim: one note can be almost 1 MiB long, and the list has no limit. The number is enough to know whether to ask.
- Counting before the claim: the last holder may write one more note until the takeover.
- An error if the notes cannot be counted: the session would hold the task without knowing its version.
- An empty list for a task that is not on the board: a session with a misspelled id would think that nobody left a note.

## Consequences
- A claim sends one request more. The server reads the whole `notes` table for it (ADR 0081) and sends the full text of the task's notes, only for them to be counted.
- A claim takes up to 5 seconds longer if the server stops answering right after it. A program that uses `McpServer::new`, which cannot reconnect, then has to connect again.
- `taken_over` is also true for a session that takes up its own claim again after it ran out. It is false for a task that was given back, but the notes on it are counted.
- Plain notes, and all notes from before schema number 2, are not counted, even if they name the task.
- An older `harbormaster-mcp` ignores `about` and writes a plain note. The new skill must not reach a project before the new program.
- The list of tools is longer: 4,209 bytes, was 3,849.

Tests: `mcp/tests/spec.rs`, `mcp/tests/mcp.rs`, `mcp/tests/no_server.rs` (the time limits) and `mcp/tests/skill.rs`.

Revisit: a request that answers with only the number, if claims become slow on a board with many or long notes. The reply to `task_claim` stays the same.

Edit (2026-12-24): `task_get`, `task_claim` and `task_notes` now say `there is no task t9`, in the words of the server; before, they said `no task t9`. An error that the server sends keeps its usual prefix `server: `, so `note_add` answers `server: there is no task t9`. All of them show a long or odd id by the same rule ([ADR 0081](0081-notes-by-task.md)). The rule is in the server and in the MCP server, and a test compares the two.

# 0076. `create_task` refuses fields it does not know

Status: proposed, 2026-12-23.

## Context
- [ADR 0071](0071-create-a-task-with-its-brief.md) added `create_task` to the store. This one puts it on the wire.
- The server ignores request fields it does not know. An `insert_task` with a `brief` gets `{"ok":true}` and the brief is gone. A misspelled field goes the same way, and so will a field that a newer client sends to an older server.
- [ADR 0044](0044-fenced-notes.md) already rejected new optional fields on an old operation for this reason.

## Decision
- A new operation, `create_task {id, title, created_by, brief?, repo?, assignee?}`, answering `{"created": bool}`. `null` counts as left out. The server sets the times. The refusals are those of ADR 0071, as `{"error", "code"}` ([ADR 0060](0060-refusal-codes-and-portable-text.md)).
- `create_task` refuses a request with a field it does not know, before anything is stored: ``{"error":"bad request: unknown field `breif`, expected one of ..."}``. It has no `code`, like every other bad request, and the connection stays open.
- Operations added from now on do the same. The existing ones stay as tolerant as they are.
- In the client, `create_task(&NewTask) -> Created`, with two types of its own that match those in `crewlog`. It sends an optional field only when it is set. So a newer client works with an older server until it uses something that server does not have.
- A server without the operation answers `unknown variant` and stores nothing. The client returns that as an error and does not try `insert_task`, which would lose the brief.

In the server the request is a struct with serde's [`deny_unknown_fields`](https://serde.rs/container-attrs.html#deny_unknown_fields) inside the [tagged enum](https://serde.rs/enum-representations.html#internally-tagged) of requests, so the rule covers this request and no other.

## Rejected
- Making the existing operations strict too: it breaks a caller that sends a field which is ignored today. That belongs with the review of the wire format before it is locked.
- Naming the ignored fields in the reply: a caller that reads only `created` would not notice.
- A `code` for an unknown field: no other bad request has one, and `invalid` is about the text of a field.
- An optional field sent as `null`: a server that does not know the field would refuse every task from a newer client.

## Consequences
- A field added to `create_task` later needs a server that knows it. That is meant: the caller gets an error and no half-made task.
- A task can now have a brief that its worker never reads: the reply to a claim does not show it, and an older client does not know the field. Until that changes, a worker has to read the task with `get_task`.

Tests: `harbormaster/tests/server.rs`, `harbormaster/tests/queue.rs`, `client/tests/client.rs`, and `client/tests/wire.rs` for the exact lines sent and for a server without the operation.

Revisit: a `code` for a bad request, if programs need to tell one apart. Adding it breaks nobody. Tolerating unknown fields later would break nobody either; the reverse would.

Edit (2026-12-24): not every operation added since refuses a field it does not know. `insert_note_on_task` and `list_notes` do ([ADR 0081](0081-notes-by-task.md)). `backup` ([ADR 0063](0063-backup-file.md)) does not: it takes no fields, ignores any that come with it, and sends the whole board. It only reads, so nothing is stored without the field. But a field that a later version adds to it, for example to leave something out, would be ignored by a server that does not know it.

Edit (2026-12-24): the answer of `create_task` can have a second field, `hint`, a text that asks whether the repo is spelled right ([ADR 0066](0066-a-repo-can-limit-its-claims.md)). A client that does not know it ignores it. Unknown fields are refused only in requests.

Edit (2026-12-24): `create_task` has one more optional field, `blocked_by` ([ADR 0067](0067-a-task-can-wait-for-other-tasks.md)). A server from before refuses a task that has it, as this ADR wants, and the client sends it only if it names a task.

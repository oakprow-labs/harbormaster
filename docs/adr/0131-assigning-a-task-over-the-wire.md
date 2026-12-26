# 131. Assigning a task over the wire

Status: proposed, 2026-12-26.

## Context
A task with an assignee can be claimed only by whom it is for ([ADR 0065](0065-a-task-for-someone-is-kept-for-them.md)). The store has `assign_task`, but no request reached it, so a program that talks to the server could not move such a task to another name.

## Decision
- The server has the request `assign_task {id, assignee, expected_version}`, which answers `{"assigned": bool}`. The client library has `Client::assign_task`.
- `assignee` must be there: a name, or `null` for anyone. A request without it, or with a field the server does not know, is a bad request.
- `expected_version` must be there. Anyone may assign, and nothing records who did.
- An assignment raises the version, so the dashboard says how often a task was "changed" ([ADR 0079](0079-dashboard-page.md)).
- `Store::restore` refuses a limit below 0 before anything is made ([ADR 0066](0066-a-repo-can-limit-its-claims.md)).
- The MCP tool and the skill come in a later change.

## Rejected
- A missing `assignee` read as `null`, as `create_task` does: a sender that forgets or misspells it would open the task to everyone.
- A reason beside `false`: a claim, a release and a finish give none either, and `get_task` shows it.
- An assignment without `expected_version`: one assignment could undo another without anyone noticing (the author's own).
- "Claimed, released or assigned" on the dashboard: it would have to change again with the next request that raises the version.
- One change with the MCP tool and the skill: more than one review can take in (the author's own).

## Consequences
- A server without the request answers `unknown variant` and changes nothing.
- There is no authentication, so a name is what the caller says, and anyone can assign a task to itself and then claim it.
- A task that was only assigned, 10 times, shows as passed around.
- Revisit: restrict who may assign, or record who did, once something proves who is calling; it is a check in the server's handling of the request, and restricting it breaks callers that rely on anyone.
- Revisit: the names `assign_task`, `id`, `assignee` and `expected_version` are on the wire; renaming them after a release breaks clients, so it would need a second name kept beside the first.

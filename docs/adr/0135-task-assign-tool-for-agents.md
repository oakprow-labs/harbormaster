# 135. The MCP tool task_assign

Status: proposed, 2026-12-26.

## Context
The server has `assign_task` ([ADR 0131](0131-assigning-a-task-over-the-wire.md)), but an MCP session had no tool for it. How the tool answers and why, and what was rejected for it, is in the edits of 2026-12-24 to [ADR 0065](0065-a-task-for-someone-is-kept-for-them.md).

## Decision
- The tool is `task_assign {id, assignee, expected_version}`. All three are required, and `null` as `assignee` is anyone.
- As in [ADR 0086](0086-null-and-an-argument-a-client-adds.md), it refuses an argument it does not know and lets `wait_for_previous` through.
- The skill says never to assign a task to oneself to get round a refusal, but to ask.
- The tool list gives `assignee` the type `["string", "null"]`.

## Rejected
The first three are the author's own.

- The name `assign_task`, as on the wire: the other task tools are `task_` and then the verb.
- A skill that says nothing about assigning to oneself: a refusal would then have an easy way round.
- The type `"string"` alone: a client that checks a call against the list would refuse `null`.
- The other alternatives are in [ADR 0065](0065-a-task-for-someone-is-kept-for-them.md).

## Consequences
- The skill's advice is not enforced: there is no authentication.
- No client that cannot read a list of types has been looked for.
- Revisit: if a client fails on the list of types, give `assignee` another schema in `tool_defs` in `crates/mcp/src/lib.rs`; a call with `null` must keep working.
- Revisit: the name `task_assign` is cheap to change only before a release; after one it needs a second name kept beside it.

# 141. Show and remove links between tasks in the server and the client library

Status: proposed, 2026-12-26.

## Context

This is the server and client library part of step 4 of [ADR 0067](0067-a-task-can-wait-for-other-tasks.md), which has the requests, the replies, what older versions do, the sizes and what was rejected for them. Until this change links could be made and removed only through `crewlog`.

## Decision

- The requests and names of ADR 0067 are taken as written there: `blocked_by` in `create_task`, `get_task` and `list_tasks`, the request `remove_blocker`, and `blocked_by`, `Blocker` and `remove_blocker` in the client library.
- The MCP tools follow in a change of their own.

## Rejected

The author's own alternatives, beside those in ADR 0067:

- The MCP tools and the skill in the same change: it would be too large to review well.
- The requests without the client library: a Rust program could neither see what a task waits for nor take a link away.

## Consequences

- Until the MCP tools follow, an agent that uses them sees neither the links nor a way to remove one.
- `Blocker` is `#[non_exhaustive]`, so a field can be added to it without breaking a caller. The names on the wire and in the library cannot be changed after a release without breaking programs.

Revisit: the list of tasks gets too long for its readers. A request that leaves `blocked_by` out of `list_tasks`, or one for the links alone, would be added in `listed_json` of the server and in the client library.

# 142. Make, show and remove links between tasks in the MCP tools

Status: proposed, 2026-12-26.

## Context

This is the MCP tools and skill part of step 4 of [ADR 0067](0067-a-task-can-wait-for-other-tasks.md), which has the tools, what they answer, what older versions do and what was rejected for them. Until this change an agent that used the tools could neither make, see nor remove a link.

## Decision

- As ADR 0067 says: `blocked_by` in `task_create`, a new tool `task_unblock`, `blocked_by` on every task in `task_get` and `task_list`, and the filter `waiting`.
- `task_claim` of a waiting task sends the claim, and the reason is the server's.
- `{"removed":false}` is a normal answer.

## Rejected

The author's own alternatives, also recorded in ADR 0067:

- Removing a link with an argument of `task_assign`: that tool needs `expected_version` and changes whom a task is for.
- An error for `{"removed":false}`: repeating a call whose answer was lost would look like a failure.
- A claim refusal written in the MCP server: it could be out of date, and would come before `not_for_you`.
- Leaving out an empty `blocked_by`: the replies of the tools and of the server would differ.

## Consequences

- Every agent session carries one more tool description.
- A misspelled id in `task_unblock` is answered like a link that is not there.
- The name `task_unblock`, its arguments and its reply cannot be changed after a release without breaking programs.

Revisit: agents remove links by mistake, or misspelled ids go unnoticed. A refusal of an unknown id would be added to `remove_blocker` in the server and passed on by `task_unblock` in `crates/mcp/src/lib.rs`.

# 146. Cancel and reopen tasks in the server, the client and the MCP tools

Status: proposed, 2026-12-27.

## Context

The store can cancel and reopen a task, but only a program that uses `crewlog` or the writer queue could ask for it. This is the third part of cancel and reopen. [ADR 0068](0068-a-task-can-be-cancelled.md) has the rules, the requests, the tools, what older versions do and what was rejected.

## Decision

- The requests `cancel_task` and `reopen_task`, the client methods of the same names and the MCP tools `task_cancel` and `task_reopen` are taken as written in ADR 0068.
- The dashboard gets no new section.
- The skill says to reopen a failed task of a chain, and to cancel a task that nobody is to do.

## Rejected

Beside those in ADR 0068, the author's own alternative:

- Keeping the old advice for a failed task in a chain, to make new tasks for it and for what waits on it: the links would have to be made again.

## Consequences

- The request, method and tool names cannot be changed after a release without breaking programs.
- A cancelled task is listed under Other on the dashboard's board and not on its page of finished tasks.

Revisit: cancelled tasks get hard to find on the dashboard. A section for them would then be added to the page's rules, which breaks nobody.

# 144. Reopen a task in the store and keep how it ended, with schema number 6

Status: proposed, 2026-12-27.

## Context

A failed or cancelled task was final. This is the second part of cancel and reopen. [ADR 0068](0068-a-task-can-be-cancelled.md) has the rules of `reopen_task`, the record of how a task had ended, what a restore now does, what older versions do and what was rejected for them.

## Decision

- `reopen_task`, the table `task_ends` and schema number 6 are taken as written in ADR 0068, in the store, both backends and the writer queue.
- A record has its own type, `TaskEnd`. A `Snapshot` carries the records in `task_ends`, so that a backup keeps them.

## Rejected

The author's own alternatives, beside those in ADR 0068:

- Leaving the version of a `failed` task alone in a restore: after a reopen, a number from before the restore could be good again.
- A call that reads the records: nothing needs it yet.
- Offering reopen over the wire and in the MCP tools here: it would be too large to review well.

## Consequences

- Until the wire and the MCP tools follow, only a program that uses `crewlog` or the writer queue can reopen.
- Only a backup shows the records.
- The names `reopen_task`, `TaskEnd` and `task_ends`, the `task_end` line of a backup file and number 6 cannot be changed after a release without breaking programs, databases or files.

Revisit: somebody needs to see how a task had ended without making a backup. A call that reads `task_ends` would then be added to `Store` and the wire.

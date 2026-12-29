# 143. Cancel a task in the store, with schema number 5

Status: proposed, 2026-12-26.

## Context

A task could be ended only by claiming and finishing it. This is the first part of cancel and reopen. [ADR 0068](0068-a-task-can-be-cancelled.md) has the rules of `cancel_task`, what older versions do and what was rejected for them.

## Decision

- `cancel_task` and the state `cancelled` are taken as written in ADR 0068, in the store, both backends and the writer queue.
- Cancel and reopen are built as separate changes, cancel first.
- Schema number 5 is an upgrade step with no statement. It only raises the number.

## Rejected

The author's own alternatives, beside those in ADR 0068:

- Cancel and reopen in the same change: it would be too large to review well.
- No new schema number, as no table changes: a build that does not know `cancelled` would open a database that may hold it.
- Offering cancel over the wire and in the MCP tools here: it would be too large to review well.

## Consequences

- Until reopening follows, `cancelled` and `failed` are both final.
- Until the wire and the MCP tools follow, only a program that uses `crewlog` or the writer queue can cancel.
- The name `cancel_task`, the state `cancelled` and number 5 cannot be changed after a release without breaking programs or databases.

Revisit: a task with a live claim must be stopped at once. `cancel_task` in both backends would then also take a claim at its version.

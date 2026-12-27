# 139. Make and remove task links before claims look at them

Status: proposed, 2026-12-26.

## Context

This is step 2 of [ADR 0067](0067-a-task-can-wait-for-other-tasks.md), which has how links are made and taken away, what is refused and what was rejected for that. It is reviewed apart from step 3, the rule for claims.

## Decision

- This change has `NewTask::blocked_by`, `Store::remove_blocker` and the refusal `has_links`. A claim does not look at the links, and the docs of `claim_task_leased` and the spec say so. It is not released without step 3.
- A restore on Turso ends its transaction like a creation does: if the rollback fails too, the caller gets the first error.

## Rejected

The author's own alternatives:

- Steps 2 and 3 in one change: too large to review.
- Refusing `blocked_by` until claims look at the links: links could not be tested through the public API, and the refusal would be removed again in the next change.
- Giving the error of the failed rollback: it says that there is no transaction, and hides why the restore failed.

## Consequences

- A claim of a waiting task wins until step 3.
- A client of the server can get `has_links`, and no request removes a link until step 4.

Revisit: a release before step 3 is in. The release notes would then have to say that `waiting` is only shown; nothing in the code would change.

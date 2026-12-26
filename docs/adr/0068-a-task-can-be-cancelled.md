# 0068. A task can be cancelled

Status: accepted, 2026-12-25.

## Context
The only way to end a task was to claim it and finish it. A task can be waiting, for someone else or in a paused repo, and then whoever wants to close it cannot claim it. A task that nobody wants any more stayed open for good. [ADR 0043](0043-task-lifecycle.md) made `done` and `failed` final and rejected reopening, because the owner had not been asked who may reopen. The owner has since said yes to a `cancelled` state, to reopening failed and cancelled tasks but never done ones, and to a record of each failure.

## Decision
- `cancel_task(id, expected_version, now) -> bool` in `Store`. It works on an open task, whatever its links, limit or assignee, and on a claim whose lease has ended (`now >= lease_until`). A live claim is refused, and so is a claim stored without a lease, which never ends ([ADR 0056](0056-every-claim-has-an-end.md)).
- The state is `cancelled`, a new stored word. The owner and the lease are cleared: on a finished task the owner is who ended it, and the last holder of a claim that ran out did not end this one.
- The version rises by one, so a claim or an assignment at the version read before is refused. The caller holds no claim and passes the version it read, so the argument is `expected_version`, as in `assign_task`.
- Links and notes stay. A task that waits for a cancelled one goes on waiting, because only `done` counts as finished. `remove_blocker` frees it.
- A cancelled task no longer counts as work of its repo in `list_repos` or for `new_repo`.
- A restore raises the version of a cancelled task, as of every task that is not `done` or `failed`, so that numbers from before the restore do not come back if it is reopened.
- Schema number 5 ([ADR 0059](0059-schema-number.md)). It changes no table. It keeps a build that does not know the word `cancelled` away from a database that may hold it. The backup file needs no new line: the state is a field it already has.
- Failed and cancelled tasks are to be reopened by a `reopen_task` that first records how the task ended, so that a failure is not lost. That call and its table are not built yet, so both states are final for now.
- Anyone who reaches the store may cancel. Who did it is not recorded until callers have an identity.

## Rejected
- Reporting a cancelled task as `failed`: a list of what failed would mix work that was tried with work nobody wanted.
- Cancelling a live claim: the worker would learn of it only at its next call. The caller waits for the lease to end.
- Deleting the task: links and notes would point at nothing.
- Keeping the last holder's name: it would count against someone who did not end the task.

## Consequences
- `failed` blocks the tasks behind it until it can be reopened; `remove_blocker` is the way past it, and past a cancelled one.
- `0.2.0-alpha.2`, and every later build that does not know the schema number of the upgraded database, refuse it. `0.1.0-alpha.1` and `0.2.0-alpha.1` do not read the schema number and must not be started on it (ADR 0059).
- A server, client and MCP tools that offer cancelling over the wire are a later change. Until then only a program that uses `crewlog` or the writer queue can cancel.
- Whoever has their own `Store` must add the method.

Revisit: if a task with a live claim must be stopped at once, `cancel_task` could also take a claim at its version; the holder's next call would then be false.

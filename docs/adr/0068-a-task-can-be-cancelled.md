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

Edit (2026-12-25): a task can now be reopened too, so this entry also covers reopening. Under Decision, these replace the bullets on the version at a restore, on `reopen_task` not being built yet and on who may cancel:
- `reopen_task(id, expected_version, now) -> bool` in `Store`. It works on a `failed` or `cancelled` task, never a `done` one, because tasks behind a done one may already be running. The task is `open` and unowned, its version rises by one, and everything else stays.
- A reopen would lose who failed the task and when. So the same transaction first writes a row to `task_ends (task, version, state, owner, ended_at)` with the key `(task, version)`. `ended_at` is the `updated_at` from before; `owner` is empty for a cancelled task. A row with the same key can only be left by a task that was deleted by hand, and is written over.
- Schema number 6 adds that table. It is a step of its own, because a build from between the two changes can already have left a database at number 5 without it.
- A restore raises the version of every task that is not `done`, failed ones too, so that numbers from before it do not come back after a reopen. This changes [ADR 0063](0063-backup-file.md).
- The backup file has a `task_end` line for each row, counted by `task_ends` in the last line. A file with a schema below 6 that has one is refused.
- Nothing reads `task_ends` except a backup.
- Anyone who reaches the store may cancel or reopen. Who did it is not recorded until callers have an identity.

Edit (2026-12-25): also rejected, for reopening:
- Reopening a `done` task: the tasks behind it may already have started.
- Making a new task in place of a failed one: the links to the old one would have to be made again.
- A history row for every change: each claim and finish would become two writes. Only a reopen loses anything.
- Putting `task_ends` into step 5: a database at 5 without the table would never get it.

Edit (2026-12-25): consequences with reopening. The first two bullets here replace the ones on `failed` blocking and on the later change over the wire, and the third replaces the one on your own `Store`:
- A failed or cancelled task blocks the tasks behind it until it is reopened and done; `remove_blocker` is the other way past it.
- A server, client and MCP tools that offer cancelling and reopening over the wire are a later change. Until then only a program that uses `crewlog` or the writer queue can do them.
- Whoever has their own `Store` must add the two methods.
- `0.2.0-alpha.2`, and every later build that does not know schema number 6, refuse a backup file with schema 6.
- A record stays if its task is deleted by hand.

Edit (2026-12-25): cancelling and reopening in the server, the client library, the MCP tools and the skill. This replaces the bullet on the later change over the wire.
- **Requests** `cancel_task {id, expected_version}` answering `{"cancelled": bool}`, and `reopen_task` with the same fields answering `{"reopened": bool}`. A field that the server does not know is a bad request ([ADR 0076](0076-create-task-refuses-unknown-fields.md)).
- **Client library:** `cancel_task` and `reopen_task`.
- **MCP:** the tools `task_cancel` and `task_reopen`, which answer with the new version and, on `false`, read the task to say why, as `task_assign` does. `task_list` can filter by `cancelled`.
- **Dashboard:** no new section. A cancelled task is listed under Other with its state, like a waiting one.
- **Tests:** for the requests, `harbormaster/tests/server.rs`, `client/tests/client.rs` and `client/tests/wire.rs`; for the tools, `mcp/tests/spec.rs`, `mcp/tests/mcp.rs`, `mcp/tests/no_server.rs` and `mcp/tests/skill.rs`.

Edit (2026-12-25): older versions, tried with programs built from `0.2.0-alpha.2` and from this change, on Turso and Postgres:

| Client | Server | What happens |
|---|---|---|
| `harbormaster-mcp`, `0.2.0-alpha.2` | this one | `task_list` shows the state `cancelled` but cannot filter by it. `task_claim` says `c1 is already cancelled`. A reopened task is claimed as usual. |
| this one | `0.2.0-alpha.2` | `task_cancel` and `task_reopen` say that the server is too old, and nothing changes. A list of `cancelled` tasks is empty. |

Edit (2026-12-25): rejected for the requests:
- One request that sets any state: it would have to say for each pair of states whether it is allowed.
- A cancel or reopen without `expected_version`: a sender that had not seen the last change could end or reopen work by mistake.
- A section of its own on the dashboard: the page's rules for its sections can change later and break nobody.

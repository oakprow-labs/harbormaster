# 0043. Task lifecycle: list, done, failed, release

Status: accepted, 2026-12-21. GP said yes to task listing with a done state, to a way to release a claim, and to fencing (cross-session message, 2026-12-21).

## Context
A task could only go `open` to `claimed`. Nothing marked it finished, nothing gave a claim back, and an agent could not list the board. The dogfood run found all three missing. GP's second ask, fencing, is that a holder whose claim lapsed or was taken over cannot keep writing.

## Decision
New states `done` and `failed`, final. New `Store` operations:
- `list_tasks(state: Option<&str>)`: id order, optionally one state.
- `finish_task(id, owner, version, now, outcome)`: `outcome` is `done` or `failed`; anything else is `Error::Config`. It succeeds only when the task is `claimed` by `owner`, its version is exactly `version`, and its lease is absent or live (`now < lease_until`, so the expiry instant is already too late, as in ADR 0019). It clears the lease and keeps the owner as a record of who finished.
- `release_task(id, owner, version, now)`: the same guard, then the task is `open`, unowned, lease cleared, and the version rises by one. The next claimer passes the new version.

The version is the fencing token. Every write that ends or gives back a claim carries the version the holder was handed at claim time, and the store compares it in the same statement that changes the row. A holder that was reclaimed after expiry has a stale version and is refused; so is one that was released. `claim_task` and `claim_task_leased` now also refuse tasks that are `done` or `failed`; before, a finished task would have taken a claim at a matching version.

The MCP server returns `version` from `task_claim` and requires it on `task_done`, `task_fail` and `task_release`. Rejected: letting the MCP server read the current version when the agent leaves it out. That would make the check always pass, and fencing exists to catch the stale holder.

Rejected: a reopen operation for failed tasks. A failed task stays failed; a new task with a new id is the retry. This is cheap to add later, and it is left out because who may reopen is a policy question that GP has not been asked.

Rejected (the author's own alternative, no source): one `complete_task` and one `fail_task` method. Two methods differ only by a string, and a shared `outcome` keeps the SQL in one place.

## Consequences
`Store` gains three methods, the wire format three ops, the client three methods, the MCP server four tools (`task_list`, `task_done`, `task_fail`, `task_release`). `Task.state` documents four values. Existing databases need no migration: no new column. Fencing of notes written under a claim is a separate step (next ADR). Revisit: if agents find the required `version` too heavy, the MCP tools could cache it per owner and id; the cost is the same stale-holder risk after a restart.

Edit (2026-12-24): a reader can see a fifth state. An open task that waits for another one is reported as `waiting` ([ADR 0067](0067-a-task-can-wait-for-other-tasks.md)). The four states here are still all that is stored.

Edit (2026-12-25): `failed` is no longer final. A `failed` or `cancelled` task can be reopened, a `done` one never, which replaces the rejection of a reopen operation above. `cancelled` is a new stored state, so there are now five, and a claim refuses a cancelled task too ([ADR 0068](0068-a-task-can-be-cancelled.md)).

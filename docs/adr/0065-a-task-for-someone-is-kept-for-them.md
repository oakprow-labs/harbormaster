# 0065. A task for someone is kept for them

Status: proposed, 2026-12-24. Updates ADR 0052, 0062 and 0071.

## Context
- A task can have an assignee since [ADR 0071](0071-create-a-task-with-its-brief.md), but it is only a label. Whoever claims first gets the task, so nobody can rely on handing one to a machine or a session.
- Nothing changes the assignee of a task that is there.

## Decision
**Whom a task is for.** A task for `pc` is for `pc` and for every name that begins with `pc/`, such as `pc/alice`. It is not for `pc2`, `PC`, `box/pc` or an empty name. A task for `pc/alice` is not for `pc`. A task with no assignee is for anyone. This is the rule that the filter `for` of `task_list` has already ([ADR 0080](0080-briefs-names-and-filters-in-the-mcp-tools.md)).

**A claim and a takeover need the task to be for their `owner`.** The rule is a part of the one statement that claims, on both databases, so it takes no read of its own:

```sql
AND (assignee IS NULL OR assignee = :owner
     OR substr(:owner, 1, length(assignee) + 1) = assignee || '/')
```

- Anyone else is refused with the new code word `not_for_you` ([ADR 0060](0060-refusal-codes-and-portable-text.md)): `t1 is for pc/alice, not box/w3`. A long or odd name is shown as ids are (the edit of 2026-12-24 in [ADR 0081](0081-notes-by-task.md)).
- `claim_task_leased` and `reclaim_expired` keep their signatures. If the version or the state is wrong, or the lease has not ended, the answer is `false`, as before, whoever asks. Only a call that would have won under another name is refused.
- A takeover has the same rule: the task of a machine that went to sleep waits for a session on that machine.
- A client that does not show briefs still gets `brief_not_shown` first for a task that has one ([ADR 0078](0078-a-brief-goes-only-to-a-client-that-shows-it.md)), whoever the task is for.
- Renewing, finishing and releasing do not look at the assignee. A task that is given back is still for the same name.

**`Store::assign_task(id, assignee: Option<&str>, expected_version, now) -> bool`** changes whom a task is for. `None` is anyone.

- It works on an open task, and on a claim whose lease has ended (`now >= lease_until`, as for a takeover). Such a claim it also gives back: the task is `open` and unowned.
- The version always rises by one, also if the name is the same. A claim at the version read before is refused, and so is every write of the old holder.
- `false` means that nothing changed: another version, a live claim, a claim without a lease, a finished task, or no such task.
- The new name follows the rule of ADR 0071 for an assignee, so U+0000, a space, an empty name or more than 200 bytes is `invalid`.
- `now` becomes `updated_at`, one more change than [ADR 0062](0062-times-and-task-columns.md) lists.
- The argument is `expected_version`, not `version`. By [ADR 0052](0052-only-an-open-task-can-be-claimed.md) `version` names a claim that the caller speaks about; here the caller holds none and passes the version it read.
- Anyone may assign any task.

There is no request for `assign_task` yet. The server, the client and the MCP tools get it in the next change. The refusal needs nothing new: the server, the client library and `harbormaster-mcp` pass it on as they do every refusal.

## Breaks
- **This is stricter than `0.2.0-alpha.2`**, where anyone can claim a task that has an assignee, and take it over. A program that relied on this now gets an error.
- Whoever has their own `Store` in Rust must add `assign_task`.
- No request, reply, table or backup file changes, and the schema number stays 2.

## Rejected
- Keeping the label only: a handoff that anyone can take is not a handoff.
- Letting anyone take over a claim that has ended. When a machine sleeps past its lease, another one would get its task, and could mark it failed.
- `false` with no reason for a task that is for someone else: the caller would take it for a lost race and come back.
- Checking the name before the claim, in a statement of its own: one more read for every claim, also for one that is granted. It would also be right only as long as every assignment raises the version, so that a claim at the version that was checked fails.
- An assignment that leaves the version of an open task alone: a claim at the version from before would then still win, by a session that read the task under its old name.
- An error in place of `false` when a task cannot be assigned: a claim, a release and a finish answer `false` too.
- A "claim anyway" switch: it hides a reassignment in an ordinary claim.
- Reassigning a live claim: its holder is at work. It can release the task first.

## Consequences
- A task for one session that never comes back waits until someone assigns it. A task for a machine (`pc`) avoids that.
- To hand on a task that you hold, make a new one for the other session and then finish your own.
- A claim that `0.1.0-alpha.1` stored without a lease never ends (ADR 0056), so it cannot be assigned. Only its owner's name frees it.
- There is no authentication yet. A name is what the caller says, so the rule stops a mistake and not an attack. Nothing records who assigned a task.
- On a board from `0.2.0-alpha.2`, a task may be held by someone it is not for. That holder can go on, renew and finish. Once the lease has ended it cannot take the task back.
- A server of version `0.2.0-alpha.2` still opens the database, because the schema number is the same, and lets anyone claim any task.
- A claim that is not granted costs one more read, to tell `false` from a refusal. What it says can be a moment newer than the claim: if the task was assigned in between, the answer is `false`.
- A restore keeps the assignee and raises the version ([ADR 0063](0063-backup-file.md)), so an assignment at a version from before it is refused.
- The dashboard reads the version as how often a task was claimed or released ([ADR 0079](0079-dashboard-page.md)). Assignments count too, so its words have to change together with the request.

Tests: the contract in `crewlog/tests/common/mod.rs` on Turso, MVCC and Postgres, with a table of names; claims, takeovers, renewals and assignments at the same moment in `crewlog/tests/claim_races.rs`; `kill -9` in `crewlog/tests/assign_crash.rs`; `crewlog/tests/restore.rs`; `harbormaster/tests/server.rs` for the refusal on the wire.

Revisit: let others take over an ended claim if such tasks are often left waiting. That breaks nobody; making the rule stricter later would.

Edit (2026-12-24): with [ADR 0066](0066-a-repo-can-limit-its-claims.md) the schema number is 3, in the same release. So `0.2.0-alpha.2` no longer opens the database, and a claim can also be refused because its repo is full.

Edit (2026-12-24): on the wire, in the server and the client library. This is the next change that the Decision names.
- `assign_task {id, assignee, expected_version}` answers `{"assigned": bool}`. The time is the server's. A name that breaks the rule is `invalid`, as in the store.
- `assignee` must be there: a name, or `null` for anyone. Without it the request is a bad request, and so is one with a field that the server does not know ([ADR 0076](0076-create-task-refuses-unknown-fields.md)). Nothing changes in either case.
- A server without the request answers `unknown variant` and changes nothing. The client library returns that as an error.
- No request that is there already changes.

Edit (2026-12-24): rejected for the request:
- A missing `assignee` read as `null`, as `create_task` does: a sender that forgets or misspells it would open the task to everyone.
- A reason beside `false`: a claim, a release and a finish give none either, and `get_task` shows it.

Edit (2026-12-24): tests for the request: `harbormaster/tests/server.rs`, `client/tests/client.rs` and `client/tests/wire.rs`. `harbormaster/tests/reliability.rs` runs assignments and claims through a server that is killed with `kill -9`; `crewlog/tests/assign_crash.rs` stays, for programs that use the store directly.

Edit (2026-12-24): in the MCP tools and the skill.
- A new tool `task_assign {id, assignee, expected_version}` answers `{"assigned": true, "version": 2, "assignee": "box"}`, with the new version and whom the task is for now. All three arguments are required, and `null` as `assignee` is anyone. An argument it does not know is an error ([ADR 0080](0080-briefs-names-and-filters-in-the-mcp-tools.md)).
- The `assignee` in the answer is the name that was sent, since the server stores it as it is. A model that wrote the word `"null"` where it meant `null` sees there that the task is now for a name.
- After a `false` it reads the task and says why nothing changed: who holds it and until when, that it is finished, that it does not exist, or that it is at another version by now.
- With a server from before the request nothing changes, and it says to upgrade the server.
- The skill says never to assign a task to oneself to get round `not_for_you`, but to ask. Nothing in the server stops it.
- In the list of tools the type of `assignee` is `["string", "null"]`, the first list of types there. A client that checks a call against the list would otherwise refuse `null`. One that cannot read such a list may fail on it; we did not look for one.
- The list of tools is longer: 4,664 bytes, was 4,209.

Edit (2026-12-24): rejected for the tool:
- Reading the version itself, as `task_claim` does: a session that decides from an old reading would undo what another one has assigned since, without a sign.
- The name `version` for the argument: in the other tools that is the version of the caller's own claim.
- An empty string for anyone: in the other tools that is an error.
- Refusing the word `null`: it is a name by the rule of ADR 0071, and the server would still take it from other clients.
- Reading the task again for the answer: that can fail after the change is made, or show a later one.

Edit (2026-12-24): tests for the tool: `mcp/tests/spec.rs`, `mcp/tests/mcp.rs`, `mcp/tests/no_server.rs` and `mcp/tests/skill.rs`.

Edit (2026-12-26): with [ADR 0067](0067-a-task-can-wait-for-other-tasks.md) a claim can also be refused because the task waits for others. `not_for_you` comes before both, so it no longer means that another name would have won.

# 0052. Only an open task can be claimed, and lease calls name the claim's version

Status: accepted, 2026-12-22. Updates ADR 0005, 0013 and 0019. ADR 0056 gives every claim an end.

## Context
`claim_task` and `claim_task_leased` checked only the version, so a caller that passed the current version took a task someone still held. ADR 0013 and ADR 0019 left that open for GP. `renew_lease` checked the owner's name but not the version, and sessions may share a name: an old session could extend the lease of the one that replaced it. The MCP server compared a lease with its own machine's clock before it asked for a takeover, so a wrong clock could keep an expired task out of reach.

## Decision
- `claim_task` and `claim_task_leased` succeed only on a task whose state is `open`, at the expected version. A held task changes hands in two ways: `reclaim_expired` once its lease has ended, or `release_task` and then a new claim.
- `renew_lease` and `reclaim_expired` take the claim's `version`, in the `Store` trait, the wire format, the client library and the `task_renew` tool. Any other version is refused and nothing changes. A renewal keeps the version; a takeover raises it by one.
- For a task held under a lease, the MCP server always asks the server to reclaim it at the version it read. If that is refused it reads the task again and says who holds it and until when.
- The boundary is the one of ADR 0019: at `now == lease_until` a renewal is refused and a takeover granted.

The field is `version`, as in `finish_task`, `release_task` and `insert_note_fenced`: it names an existing claim. `expected_version` stays the name for claiming an open task.

## Rejected
- Refusing a claim only while a lease is live (the revisit note of ADR 0019). A claim made without a lease could still be taken by anyone, and `claim_task` is given no time to compare with.
- Leaving it as it was. The MCP tools already refused a held task, but a program that followed `docs/USAGE.md` could take one.
- New operation names, with the old ones kept. The old ones would keep the hole.
- An optional version on the wire. A caller that leaves it out is the one that needs the check.
- Building the refusal from the first read, which saves a request. After a lost race it would name the previous holder.

## Consequences
- A claim without a lease never expires and cannot be taken over (updated by ADR 0056: no new claim is made without a lease, so this holds only for those already stored): only its owner can free the task, with `release_task` or `finish_task`. The server checks the name, not who sends it, so today an operator can release a stuck task with the owner's name and the version from `get_task`.
- Breaking: `renew_lease` and `reclaim_expired` gain a `version` argument in `Store`, `WriterQueue` and the client, as do the client's two `_until` forms. The new server answers a `renew_lease` or `reclaim_expired` without `version` with an error, so a `0.1.0-alpha.1` client can no longer renew or take over.
- An older server ignores the new field and does not check it, so the server and every `harbormaster-mcp` are upgraded together.
- No migration: no column changes.
- Revisit: the narrower rule would need one more condition in each claim statement. The version checks on renewals and takeovers stay either way.

Edit (2026-12-24): there is a third way for a held task to change hands. Once its lease has ended, `assign_task` gives it back and says whom it is for ([ADR 0065](0065-a-task-for-someone-is-kept-for-them.md)). A claim and a takeover now also need the task to be for their `owner`.

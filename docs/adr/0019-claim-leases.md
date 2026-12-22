# 0019. Claim leases

Status: accepted, 2026-12-21. GP asked for the work and confirmed the names, with `heartbeat` renamed to `renew_lease`. ADR 0052 updates the claim, renew and reclaim rules, and ADR 0056 gives every claim an end.

## Context
A claim never expires today, so an agent that crashes holds its task for ever. The roadmap puts leases at 0.2.0. GP has not answered whether `claim_task` should keep taking over an already claimed task when the version matches.

## Decision
Leases are additive; `claim_task` keeps its version check and its takeover behaviour, and now clears any lease (a plain claim never expires, even over a leased one). Tasks get one nullable column, `lease_until` (Unix seconds). A task with a NULL `lease_until` never expires, as before. New `Store` operations:
- `claim_task_leased(id, owner, expected_version, now, ttl) -> bool`: the same version-checked claim as `claim_task`, and it sets `lease_until = now + ttl`.
- `renew_lease(id, owner, now, ttl) -> bool`: if the task is claimed by `owner` and the lease is still live, sets `lease_until = now + ttl`; version is unchanged.
- `reclaim_expired(id, owner, now, ttl) -> bool`: if the task is claimed with a lease that has expired, gives it to `owner`, bumps the version and sets a new lease.

A lease is live while `now < lease_until` and expired from `now >= lease_until`: the boundary instant counts as expired, so `renew_lease` fails there and `reclaim_expired` wins there.

Whose clock: the caller passes `now`, and the server fills it from its own clock; a client never sends it. Rejected: the store reading its own clock, which cannot be tested at the boundary and differs between Turso and Postgres. Rejected: client-supplied `now`, since a client with a skewed or lying clock could keep a lease alive for ever or take another's early.

Existing files: a database made by 0.1.0-rc.1 has no `lease_until`. `migrate` adds the column when it is missing (`PRAGMA table_info` on Turso, `ADD COLUMN IF NOT EXISTS` on Postgres) and is safe to run twice.

Rejected: changing `claim_task` to refuse live claims. It would change behaviour GP has not decided on, and callers on rc.1 rely on it. The open question stays open: `claim_task` still takes over a live claim when the version matches. Leases do not force the decision.

Name: GP chose `renew_lease` over `heartbeat` (2026-12-21) so that nobody reads the call as an agent liveness ping.

## Consequences
`Task` gains `lease_until: Option<i64>` (the struct is `#[non_exhaustive]`), and `Store` gains three methods; any external `Store` implementor must add them (pre-0.1, so allowed). The wire format gains three ops and a `lease_until` field on tasks; the server's `now` comes from the system clock. Revisit: if GP wants live claims protected, `claim_task` can refuse when `lease_until > now`; the change is one `WHERE` clause per backend.

The lease rows are tagged 0.2.0 in `docs/PROGRESS.md`, so they show on the whole-path map; the next-release map stays on 0.1.0.

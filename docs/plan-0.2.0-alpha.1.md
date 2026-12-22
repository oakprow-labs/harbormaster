# Plan to 1.0.0-alpha.1

Status: proposed, 2026-12-21. Target: 2026-12-24.

This page lists work and checks. It decides nothing: GP decides each open question in the PR that builds it, reviews every PR, and pushes the tag. Later version numbers and what 1.0 will cover are settled in the release PR (A6). Until then [roadmap.md](roadmap.md) stands.

## What the alpha is for
Everyday use for our own work, on one machine. Shapes may still change after it, and the release notes will say what changed.

## Before the tag

| # | PR | What | Needs first |
|---|---|---|---|
| A0 | #62, #63 | Update the expected replies for `lease_until` and merge | - |
| A1 | Docs match the code | Progress page, spec, usage, skill, and a runbook that can be followed | A0 |
| A2 | Safe claims | Only an open task can be claimed; renew and takeover name the claim's version; the server alone decides when a lease has ended ([ADR 0052](adr/0052-only-an-open-task-can-be-claimed.md)) | A0 |
| A3 | Not JSON, then close (merged, #64) | One error reply, then the connection closes ([ADR 0053](adr/0053-close-after-a-line-that-is-not-json.md)) | A0 |
| A4 | MCP without a server (optional) | Starts while the server is down; time limits on connecting and on each call | A2 |
| A6 | Release | Version ADR, exact pins between our crates, release notes. No code changes | A1, A2 and the checks |

A4 moves to the next alpha if it is not approved in time. A2 cannot: without it, a caller that passes the current version can take a task someone else still holds.

## Checks on the release candidate (A5, no PR)
- [ ] Data written by `0.1.0-alpha.1` opens unchanged on Turso (plain and MVCC) and Postgres.
- [ ] Old and new programs are tried together. Every mismatch is recorded, and none leaves a half-done write.
- [ ] A Postgres dump restores into an empty database, and the server runs on it.
- [ ] A Turso database copied after a clean stop opens with everything in it, plain and MVCC.
- [ ] The soak test catches a double claim planted on purpose.
- [ ] 12 hours of mixed work with repeated kills, on both backends: no acknowledged note lost, no task with two holders, memory and open files level.

A failed check stops the release. After the soak, only versions, pins and docs may change.

## Upgrading from 0.1.0-alpha.1
1. Stop all sessions and the server.
2. Back up the database.
3. Upgrade the server and every `harbormaster-mcp` together.
4. Start the server, then the sessions.

With A2 (ADR 0052), a `0.1.0-alpha.1` client can no longer renew or take over a claim on the new server. Do not open the database with `0.1.0-alpha.1` again: that version can claim a finished task.

## After the tag
Each is its own PR, or a few. The order may change.
1. A status request and useful logs.
2. Tasks that carry a brief and an addressee, and a schema version in the database.
3. Claim the next task, and reopen a failed one.
4. Tokens, before a private mesh carries real work.
5. Before the beta: refuse unknown fields, error codes, one claim result, limits on list and search replies, a maximum lease, and written compatibility rules.
6. Wait for a change instead of polling.
7. A rehearsal of the runbook in CI, including a Postgres crash.

Before we rely on it across machines, it also needs one session on a real second machine and one full working day on the installed programs.

## Not in this alpha
Authentication, public listening, a live Turso backup command, links between tasks, several organisations in one database, vectors, a C ABI. Power loss is not tested.

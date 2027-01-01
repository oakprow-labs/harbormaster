# Rollout phases

The maintainer set these on 2026-12-21; the release order was added on 2026-12-22 ([ADR 0054](adr/0054-release-order.md)). Names of the organisations that use harbormaster stay out of this repository; "org A" and "org B" stand for them.

## Phase 1: features that do not need cross-device sync
Built and dogfooded on one machine, across several repositories of one org. Released as 0.2.0-alpha.1, 0.2.0-alpha.2 and 0.2.0-alpha.3.
- Task listing, `done` and `failed` states, releasing a claim (ADR 0043).
- Fencing: writes tied to a claim carry its version and are refused once the claim is gone.
- Every claim ends: after 900 seconds if no length is given, 8 hours at most (ADR 0056).
- Local backups, with no paid storage. From 0.2.0-alpha.2 with `harbormaster backup` and `harbormaster restore` (ADR 0063); before it, with `pg_dump` or a copy of a stopped Turso database ([RUNBOOK.md](RUNBOOK.md), section 5).
- Documentation fixes the dogfood runs found.
- From 0.2.0-alpha.2: tasks with a brief, notes on a task, and a Windows check in CI.
- From 0.2.0-alpha.3: a limit on claims per repository, tasks kept for their addressee, links between tasks, cancel and reopen, a waker that starts agents, and logs of their runs.

## Between phases 1 and 2
The same build runs locally on a second machine, on Windows, with its own data, before anything connects.

## Phase 2: one org, several devices
Planned as 0.3.0.

A per-org server on a cloud machine, reached over a private mesh, with each machine of the org as a client. Agents on all of them share one task list. The org's own sessions deploy it from the install runbook in this repository.
- Postgres is the shared backend by this phase, with the reliability suite running on it.
- Mesh listening with a peer allowlist (ADR 0042); a token per machine on top.
- An install and operations runbook for a per-org server.

## Phase 3: several orgs, several repositories, several devices
A gated setup: Postgres row-level security keyed on the org, and the full graph layer. Scope is decided when phase 2 is in use. The first design step, the RLS org-gating design, is written alongside the Postgres work in phase 2.

Org A and org B stay separate deployments until then.

# Rollout phases

GP set these on 2026-12-21. Names of the organisations that use harbormaster stay out of this repository; "org A" and "org B" stand for them.

## Phase 1: features that do not need cross-device sync
Built and dogfooded on one machine, across several repositories of one org.
- Task listing, `done` and `failed` states, releasing a claim (ADR 0043).
- Fencing: writes tied to a claim carry its version and are refused once the claim is gone.
- Local backups, with no paid storage. There is no backup command: use `pg_dump`, or copy a stopped Turso database ([RUNBOOK.md](RUNBOOK.md), section 5).
- Documentation fixes the dogfood runs found.

## Phase 2: one org, several devices
A per-org server on a private mesh, with each machine of the org as a client (for example a cloud box and a local workstation). The org's own sessions deploy it from the install runbook in this repository.
- Postgres is the shared backend by this phase, with the reliability suite running on it.
- The graph layer at its minimum (docs/GRAPH.md stage G1: BLOCKS links and claim-next-unblocked).
- Mesh listening with a peer allowlist (ADR 0042); per-machine tokens on top.
- An install and operations runbook for a per-org server.

## Phase 3: several orgs, several repositories, several devices
A gated setup: Postgres row-level security keyed on the org, and the full graph layer. Scope is decided when phase 2 is in use. The first design step, the RLS org-gating design, is written alongside the Postgres work in phase 2.

Org A and org B stay separate deployments until then.

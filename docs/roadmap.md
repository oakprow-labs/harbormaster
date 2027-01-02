# Roadmap

Status: draft, 2026-12-22. harbormaster is a local coordination board for agent swarms, not long-term memory. What is planned, by crate. The release order was set by the maintainer on 2026-12-22 ([ADR 0054](adr/0054-release-order.md)); the checklist for `0.2.0-alpha.1` was [plan-0.2.0-alpha.1.md](plan-0.2.0-alpha.1.md). Every feature not yet built, up to 1.0.0, is a `missing` row in [PROGRESS.md](PROGRESS.md). Everything marked tentative is a guess made from the SPEC's open items; the order and the numbers may change. The current release is `0.2.0-alpha.3` ([release notes](release-0.2.0-alpha.3.md)); the first was `0.1.0-alpha.1` ([ADR 0028](adr/0028-first-release-0-1-0-alpha-1.md)). No release still to come has a date, and nothing here is a promise. Each item that changes the data model, the wire format or the public API gets its own ADR first.

The steps still to do, one item each, are in [plan.md](plan.md).

## Release order

| Step | What | Date |
|---|---|---|
| 0.2.0-alpha.1 | What was built by then, for one machine, a default end time for every claim (ADR 0056), plus the runs in [the plan](plan-0.2.0-alpha.1.md). The runs passed on December 22, 2026 | December 22, 2026 (planned for December 24) |
| 0.2.0-alpha.2 | More one-machine features: a backup command, tasks with a brief, notes on a task, a Windows check in CI. A 12-hour load run comes before it; its result goes in the [release notes](release-0.2.0-alpha.2.md) | see the [changelog](../CHANGELOG.md) |
| 0.2.0-alpha.3 | The rest of the one-machine features: a limit on claims per repository, an addressee on a task, links between tasks, cancel and reopen; also the waker and the logs of agent runs ([release notes](release-0.2.0-alpha.3.md)) | see the [changelog](../CHANGELOG.md) |
| Second machine, local | The same build running on a second machine, on Windows, with its own data, before anything connects | none yet |
| 0.3.0 | One server for the organisation on a cloud machine, a second machine connecting to it, a token per machine, agents on both sharing one task list | none yet |
| 1.0.0-alpha | When the formats are ready to be locked | none yet |

Where 1.0.0-alpha falls against the tentative 0.4.0 to 0.9.0 milestones below is not decided.

Tags, publishing and installs wait for the maintainer each time.

## crewlog (the storage library)

| Milestone | What | Why |
|---|---|---|
| 0.2.0 | Store trait on Turso and Postgres, MVCC opt-in, checkpoints, literal and pattern search, and claim leases (a claim carries an expiry, the owner extends it by renewing it, and an expired claim can be reclaimed; [ADR 0019](adr/0019-claim-leases.md)). Only an open task can be claimed, renewing and reclaiming name the claim's version ([ADR 0052](adr/0052-only-an-open-task-can-be-claimed.md)). Every claim has an end, so a crashed agent does not keep its task for ever: 15 minutes if none is given, 8 hours at most ([ADR 0056](adr/0056-every-claim-has-an-end.md)); only a claim stored without a lease by an older version never expires. Built | the base |
| 0.5.0 (tentative) | Indexes (edges are graph phase G1, below, not part of this milestone) | SPEC: each changes the data model, so each gets its own ADR first |
| 0.6.0 (tentative) | Vector search | same; its own ADR, and a licence check on any model or crate |
| 0.7.0 (tentative) | A C ABI and bindings | SPEC open question; not before the maintainer says |
| 0.9.0 (tentative) | Release candidate for 1.0.0: API freeze, error and option shapes reviewed, docs complete | the public API must stay stable from 1.0.0 |
| 1.0.0 | Stable API, published when the maintainer decides | the maintainer's call; no stable release until then |

Why leases came first. One tool in this niche has leases: agentmemory has a `leases.ts` in its source (checked on GitHub, Apache-2.0, TypeScript); we did not check other tools for leases. We have the version check already, so leases add one column and one rule, not a new idea.

## harbormaster (the server)

| Milestone | What | Why |
|---|---|---|
| 0.2.0 | One writer queue, JSON lines over loopback TCP, scheduled checkpoints, 1 MiB line cap; the lease operations over the wire (`claim_task` with a lease, `renew_lease`, reclaim); a client library crate so callers do not hand-write JSON lines; a lightweight MCP server over the existing operations (few dependencies, short tool descriptions so it costs agents little context; ADRs 0021 and 0022); a small Claude Code skill that says when to claim and when to write notes (ADR 0023). All built; the MCP server has been used with Claude Code only and still needs a run with one other program ([CLIENTS.md](CLIENTS.md)) | Maintainer, 2026-12-21: everything ready ships in the first release |
| 0.2.0 | From alpha.2. Built: the `backup` and `restore` commands ([ADR 0063](adr/0063-backup-file.md)), tasks with a brief ([ADR 0071](adr/0071-create-a-task-with-its-brief.md), [ADR 0078](adr/0078-a-brief-goes-only-to-a-client-that-shows-it.md)), and a Windows check in CI, which does not stop a change yet ([ADR 0061](adr/0061-windows.md)). From alpha.3. Built: a limit on claims per repository ([ADR 0066](adr/0066-a-repo-can-limit-its-claims.md)), tasks kept for their addressee ([ADR 0065](adr/0065-a-task-for-someone-is-kept-for-them.md)), links between tasks ([ADR 0067](adr/0067-a-task-can-wait-for-other-tasks.md)), cancel and reopen ([ADR 0068](adr/0068-a-task-can-be-cancelled.md)), the waker ([WAKER.md](WAKER.md)) and the logs of agent runs ([ATIF.md](ATIF.md)) | the rest of the one-machine features |
| no release set | A view-only web page of the tasks, a program of its own ([ADR 0070](adr/0070-dashboard-listener.md)). Built: a page of the tasks as the board gives them today ([ADR 0079](adr/0079-dashboard-page.md)), and how to run it ([DASHBOARD.md](DASHBOARD.md)). Built after `0.2.0-alpha.3`: the last note of each task on the page ([ADR 0205](adr/0205-the-dashboard-takes-last-notes-from-the-newest-200.md)). Not yet: tasks that wait for a person, holders who went quiet, and a check in a real browser | see at a glance what each agent is doing |
| 0.3.0 | A token per machine, on one server for the organisation ([ADR 0016](adr/0016-authentication-proposal.md), proposed) | a second machine connects |
| 0.4.0 | The rest of authentication (see [ADR 0016](adr/0016-authentication-proposal.md)) | outside users are not the first need. A private mesh address with a peer allowlist is possible before it ([ADR 0042](adr/0042-mesh-bind-and-allowlist.md)) |
| 0.8.0 (tentative) | Public-network listening (TLS and authentication from 0.3.0 and 0.4.0). Listening on a private mesh address with a CIDR allowlist is already possible ([ADR 0042](adr/0042-mesh-bind-and-allowlist.md)) | SPEC non-goal for 0.2.0 |
| 0.9.0 (tentative) | The same API freeze and review as crewlog's | one release train |
| 1.0.0 | Stable wire format and API | the maintainer's call |
| after 1.0.0 | A web UI that changes the board, clustering (SPEC non-goals); only if there is a need | not planned, no row |

## Graph layer (proposed)
Links between tasks came with 0.2.0-alpha.3 ([ADR 0067](adr/0067-a-task-can-wait-for-other-tasks.md)). Claim-next-unblocked comes before the shared server, because it is useful on one machine too (decided 2027-01-02; `GRAPH-1` in [plan.md](plan.md)). Phases G2 to G5 come after cross-device sync. Design in [GRAPH.md](GRAPH.md) ([ADR 0041](adr/0041-graph-layer-proposal.md)); no code yet, and no release number for the rest. Phases: G1 edges, `BLOCKS` and claim-next-unblocked; G2 nodes, visibility and row-level security; G3 traversal and `graph_context`; G4 embeddings and hybrid search; G5 code-graph ingestion. Claim-next-unblocked has no release yet. Each phase gets its own ADR first.

## Releases and the turso pin
One release train: the four published crates are tagged with the same version. `harbormaster-dashboard` has that version too, but is not published. Both crates keep their own version numbers ([ADR 0017](adr/0017-turso-0-9-policy.md)). The alphas do not wait for turso 0.9.0 to be stable; the pin is a pre-release ([ADR 0003](adr/0003-turso-version-pin.md), [ADR 0015](adr/0015-turso-0-8-check.md)). harbormaster is open source: `harbormaster-client` is under Apache-2.0 and everything else under AGPL-3.0-only ([README](../README.md#licence)). Versions released before that change stay under the licences they carried.

## Cross-device sync (decided direction, 2026-12-21)
One server per organisation on a machine that stays up (for us a VPS); other machines connect over a private WireGuard mesh (NetBird planned, Headscale an alternative); an SSH tunnel does for testing. Built, on `main`:
- The mesh bind and peer allowlist ([ADR 0042](adr/0042-mesh-bind-and-allowlist.md); `crates/harbormaster/tests/access.rs` tests what is refused, and no test binds a mesh address).
- Task listing, `done`, `failed` and release ([ADR 0043](adr/0043-task-lifecycle.md); `crates/harbormaster/tests/server.rs`).
- Fencing of a holder that lost its claim ([ADR 0044](adr/0044-fenced-notes.md); `a_partition_longer_than_the_lease_lets_another_machine_take_over_and_the_old_holder_learns_it` in `crates/harbormaster/tests/reliability.rs`).
- Postgres as the shared backend, with the reliability suite on it ([ADR 0045](adr/0045-reliability-suite-on-postgres.md)).
- An install runbook ([RUNBOOK.md](RUNBOOK.md)); not yet run on a real second machine.

The backup command is built too ([ADR 0063](adr/0063-backup-file.md), 0.2.0-alpha.2). Next, with its own ADR: a token per machine on top of the mesh (0.3.0).

**Later phase: one larger Postgres for several organisations**, gated by row-level security on the organisation (`SET LOCAL app.current_org`). It lines up with the graph layer's isolation rules ([GRAPH.md](GRAPH.md), proposed); until then each organisation has its own server and database, and work is cross-repository within an organisation.

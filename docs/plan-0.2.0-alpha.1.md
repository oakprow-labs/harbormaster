# Plan to 0.2.0-alpha.1

Status: proposed, 2026-12-21. Version, order and runs set by GP on 2026-12-22 ([ADR 0054](adr/0054-release-order.md)). Target: December 24, 2026.

This page lists work and checks. GP decides each open question in the PR that builds it, reviews every PR, and pushes the tag. Tags, publishing and installs wait for GP each time.

## What the alpha is for
Everyday use for our own work, on one machine. Shapes may still change after it, and the release notes will say what changed.

## Before the tag

| # | PR | What | Needs first | State on 2026-12-22 |
|---|---|---|---|---|
| A0 | #62, #63 | Update the expected replies for `lease_until` and merge | - | merged |
| A1 | Docs match the code | Progress page, spec, usage, skill, and a runbook that can be followed | A0 | merged |
| A2 | Safe claims (#65) | Only an open task can be claimed; renew and takeover name the claim's version; the server alone decides when a lease has ended ([ADR 0052](adr/0052-only-an-open-task-can-be-claimed.md)) | A0 | merged |
| A3 | Not JSON, then close (#64) | One error reply, then the connection closes ([ADR 0053](adr/0053-close-after-a-line-that-is-not-json.md)) | A0 | merged |
| A4 | MCP without a server (#66) | Starts while the server is down; time limits on connecting and on each call | A2 | merged |
| A7 | Default end time | Every claim gets an end time: 15 minutes if none is given, 8 hours at most ([ADR 0056](adr/0056-every-claim-has-an-end.md)) | A2 | merged (#70) |
| A8 | Licence (#69) | A choice of two PolyForm licences; the release notes say so, and that `0.1.0-alpha.1` keeps its licence ([ADR 0057](adr/0057-polyform-licences.md)) | - | merged |
| A6 | Release | Exact pins between our crates, release notes. No code changes | A1, A2, A7, A8, the checks and the runs | in review |

A2 cannot move to a later alpha: without it, a caller that passes the current version can take a task someone else still holds.

## Checks on the release candidate (A5, no PR)
Run on December 22, 2026 with the server and `harbormaster-mcp` built from commit `aeebdd1`; the old side is the published `0.1.0-alpha.1`.

- [x] Data written by `0.1.0-alpha.1` opens unchanged on Turso (plain and MVCC) and Postgres. Passed: every row equal, also on Turso after the old server was killed with its log not checkpointed.
- [x] Old and new programs are tried together. Every mismatch is recorded, and none leaves a half-done write. Passed: client and MCP server in both directions, on Turso (plain) and Postgres; mismatches recorded, and no failed call wrote anything.
- [x] A Postgres dump restores into an empty database, and the server runs on it. Passed with dumps of data written by the old and by the new server.
- [x] A Turso database copied after a clean stop opens with everything in it, plain and MVCC. Passed with all the database files copied.
- [x] The checker of the team runs catches a double claim planted on purpose. Passed in a short rehearsal with scripted workers: the run failed, as it should.

## Runs before the release
All four have run and passed, on December 22, 2026, on Postgres, with a server built from commit `aeebdd1`; in code, the release differs from it only in version numbers and the exact pins between our crates. One team of agents works across three repositories.
- [x] A normal run of about 45 minutes. Passed: 9 of 9 tasks done, no task held by two workers. The real tasks ended after about 14 minutes; scripted clients carried the load to the end.
- [x] A run of about 45 minutes with workers killed. Passed: four killed workers' tasks were taken over and finished. The real tasks ended after about 20 minutes. An earlier attempt did not pass because the test machine's own build queue kept a dead worker's slot, not because of the server; fixed and run again.
- [x] A run of about 45 minutes with the server restarted twice: once stopped cleanly, once killed. Passed: nothing acknowledged was lost and work went on after both stops. The real tasks ended after 13 minutes.
- [x] A 6-hour autonomous run. Passed: 26 of 26 tasks done, no task held by two workers, no error reply, claims ended and were picked up all through the run (1,488 takeovers, all by scripted clients). The real tasks ended after 4 hours 56 minutes; scripted clients carried the load to the end. The database grew from 7.2 to 9.4 MiB. Server memory averaged 34.7 MiB in both the middle and the last third, after a step up of about 12 MiB at 2.3 hours. The run alone cannot rule out a slow rise; a separate test found no leak per request, write or connection ([release notes, with its limits](release-0.2.0-alpha.1.md#runs-before-the-release)). Open files stayed level.

A run is planned to pass only if all of these hold:
- No task was held by two workers.
- Every acknowledged task and note is still there.
- Every task ended, or its claim was picked up after its end time.
- The server sent no error reply.
- With workers killed: the takeovers happened.
- With the server restarted: work went on after both stops.
- The 6-hour run: claims ended and were picked up through the whole run, and the server's memory and open files did not keep growing. The database size is reported, not judged.

A failed run is fixed and run again.

These replace the 12-hour soak for this release. The 12-hour soak moves to before 0.2.0-alpha.2, and nothing may claim one for 0.2.0-alpha.1.

A failed check or run stops the release. After the last run, only versions, pins and docs may change.

## Upgrading from 0.1.0-alpha.1
1. Stop all sessions and the server.
2. Back up the database.
3. Upgrade the server and every `harbormaster-mcp` together.
4. Start the server, then the sessions.

With A2 (ADR 0052), a `0.1.0-alpha.1` client can no longer renew or take over a claim on the new server. Do not open the database with `0.1.0-alpha.1` again: that version can claim a finished task. A `claim_task` without a `ttl`, which held a task for ever, now lasts 900 seconds (ADR 0056).

## After the tag
The order of releases is in [ADR 0054](adr/0054-release-order.md):

1. **0.2.0-alpha.2**, no date yet: a backup command, a limit on workers per repository, tasks with a brief and an addressee, links between tasks, and a Windows check in CI. Before it, the 12-hour soak: 12 hours of mixed work with repeated kills, on both backends, with no acknowledged note lost, no task with two holders, and memory and open files level. (On 2026-12-24 the limit, the addressee and the links moved to 0.2.0-alpha.3.)
2. The same build running locally on a second machine, on Windows, with its own data, before anything connects.
3. **0.3.0**: one server for the organisation on a cloud machine, a second machine connecting to it, a token per machine, and agents on both sharing one task list.

Not yet given a release: a status request and useful logs; a schema version in the database; claim the next unblocked task (graph phase G1, [GRAPH.md](GRAPH.md)), and reopen a failed one; refuse unknown fields, error codes, one claim result, limits on list and search replies, and written compatibility rules; wait for a change instead of polling; a rehearsal of the runbook in CI, including a Postgres crash.

Before we rely on it across machines, it also needs one session on a real second machine and one full working day on the installed programs.

## Not in this alpha
Authentication, public listening, a backup command, a limit on workers per repository, briefs and addressees on tasks, links between tasks, a Windows check in CI, several organisations in one database, vectors, a C ABI. Power loss is not tested.

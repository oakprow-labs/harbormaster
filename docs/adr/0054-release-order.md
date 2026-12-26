# 0054. Release order: two 0.2.0 alphas, a second machine, then 0.3.0

Status: accepted, 2026-12-22 (GP)

## Context
Earlier pages gave several version plans: `0.1.0` after turso 0.9.0 is stable ([ADR 0017](0017-turso-0-9-policy.md), [ADR 0026](0026-everything-ready-ships-in-0-1-0.md), [ADR 0028](0028-first-release-0-1-0-alpha-1.md)), and then a plan to 1.0.0-alpha.1 on 2026-12-24. `0.1.0-alpha.1` is on crates.io.

## Decision
This order replaces every earlier version plan.

1. **0.2.0-alpha.1 on December 24, 2026.** It was planned as 1.0.0-alpha.1. Same scope and date, plus these runs before the release: one team of agents working across three repositories, three runs of about 45 minutes (a normal one, one with workers killed, one with the server restarted twice, once stopped cleanly and once killed), and one 6-hour autonomous run. They are planned; none has run. For this release they replace the 12-hour soak, so nothing may claim a 12-hour soak for 0.2.0-alpha.1. Also in it, decided by GP the same day: every claim gets an end time, 15 minutes if none is given ([ADR 0056](0056-every-claim-has-an-end.md)). Nothing else is added to this date.
2. **0.2.0-alpha.2**, the rest of the one-machine features: a backup command, a limit on workers per repository, tasks with a brief and an addressee, links between tasks (moved up), and a Windows check in CI. The 12-hour soak runs before it. No date yet.
3. **The same build running locally on a second machine**, on Windows, with its own data, before anything connects.
4. **0.3.0**: one server for the organisation on a cloud machine, a second machine connecting to it, a token per machine, and agents on both sharing one task list. Per-machine tokens move here from 0.4.0; the rest of authentication ([ADR 0016](0016-authentication-proposal.md)) stays in 0.4.0.

**1.0.0-alpha comes later, when the formats are ready to be locked.**

Tags, publishing and installs still wait for GP each time.

## What it replaces
- The version parts of ADRs 0017, 0026 and 0028: `0.1.0` and `0.1.0-rc.N` as the next releases, waiting for turso 0.9.0 stable, and ADR 0026 leaving 0.2.0 and 0.3.0 unused. Whether any release in this order waits for turso 0.9.0 stable is not said; 0.2.0-alpha.1 does not. Tracking turso 0.9, our own version numbers (ADR 0017) and the published `0.1.0-alpha.1` (ADR 0028) stand.
- The version, and the 12-hour soak before it, in the plan to 1.0.0-alpha.1, now [plan-0.2.0-alpha.1.md](../plan-0.2.0-alpha.1.md).

## Rejected
- Releasing this scope as 1.0.0-alpha.1 (the earlier plan).
- A 12-hour soak before the first of these alphas (the earlier plan).
- `0.1.0` next, once turso 0.9.0 is stable (ADRs 0017 and 0028).
- Per-machine tokens in 0.4.0 (roadmap, ADR 0016).
- Links between tasks only after cross-device sync (GRAPH.md, ADR 0041).
- Connecting the second machine before the build has run on it locally (the author's own; no source gives it).

## What makes 1.0.0-alpha possible
The formats being ready to be locked. The author reads "formats" as the wire format, the database schema and the public API, with written compatibility rules (an item of the earlier plan). Which formats and which rules will be decided then.

Edit (2026-12-24): three features of point 2 are not in 0.2.0-alpha.2: a limit on workers per repository, an addressee on a task, and links between tasks. They come in 0.2.0-alpha.3, a new step between 0.2.0-alpha.2 and 0.3.0.

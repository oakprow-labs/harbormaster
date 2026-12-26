# harbormaster 0.2.0-alpha.1

**Alpha. Not for production use.** It is meant for everyday use on one machine. The API, the wire format and the file format may still change, and will not be locked before `1.0.0-alpha` ([ADR 0054](adr/0054-release-order.md)). The server listens only on the same machine unless mesh use is turned on (`HARBORMASTER_ALLOW` with a private address). Mesh use is experimental and has no authentication. Built on turso `0.9.0-pre.10`.

Crates: `crewlog`, `harbormaster`, `harbormaster-client`, `harbormaster-mcp`, each pinned to the exact same version of the others.

## New since 0.1.0-alpha.1
- Tasks can be listed, marked done or failed, and released.
- Every claim has an end: 900 seconds if you name no length, 8 hours at most. A granted claim, renewal or takeover says when it ends.
- Only an open task can be claimed. A claim has a version, and an old holder is refused once its claim is gone, also when it writes a note tied to the task.
- `harbormaster-mcp` starts without a running server, reconnects after a lost connection, and gives up after 5 seconds connecting and 30 seconds on a call. It has four new tools: `task_list`, `task_done`, `task_fail`, `task_release`. It follows the MCP specification of 2026-07-28.
- Ctrl-C or `kill` stops the server cleanly. A failed scheduled checkpoint is reported.
- A line that is not JSON gets an error, and the connection is closed.
- Mesh use: the server can listen on a private address for the peers you name.

## What breaks
- **Licence.** See below.
- `claim_task` without a `ttl` held a task for ever. It now holds it for 900 seconds.
- A claim, renewal or takeover longer than 8 hours is an error.
- A task someone holds, or a finished one, can no longer be claimed.
- The server closes the connection after a line that is not JSON. `0.1.0-alpha.1` kept it open.
- Renewing and taking over need the claim's `version`. A `0.1.0-alpha.1` client or `harbormaster-mcp` can do neither.
- Rust: `claim_task` is gone; call `claim_task_leased` and name a length. `renew_lease` and `reclaim_expired` take a `version`. Your own `Store` implementation drops `claim_task`, takes the `version` in its lease methods, and needs the new methods.

## Upgrade from 0.1.0-alpha.1
1. Stop everything: all sessions, every `harbormaster-mcp`, and every server on the database.
2. Back up. For Turso, copy every database file: the `.db` with its `-wal` file and its `.db-log` file, those that exist. For Postgres, use `pg_dump`.
3. Upgrade the server, the clients and `harbormaster-mcp` together.
4. If you use the Claude Code skill, copy `skills/harbormaster/SKILL.md` again: the old one renews without a `version`.
5. Start the server, then restart `harbormaster-mcp` (restart your sessions).

Never open the database with `0.1.0-alpha.1` again: it can claim finished tasks. If you have to go back, restore the backup. Run `pg_restore` only into an empty database. [RUNBOOK.md](RUNBOOK.md) has the backup and restore commands.

```
cargo install --locked harbormaster@0.2.0-alpha.1 harbormaster-mcp@0.2.0-alpha.1
```

### Old claims with no end
The upgrade changes no row. A claim that `0.1.0-alpha.1` stored without an end stays until someone frees it, and nobody can take it over. List the claimed tasks (change the address to your server's):

```
printf '{"op":"list_tasks","state":"claimed"}\n' | timeout 2 nc 127.0.0.1 7878
```

A task with `"lease_until":null`, or with an end years away, is one of these. Make sure its holder has stopped, then use the `owner` and `version` from the list: `finish_task` if the work was done, `release_task` if not.

```
{"op":"finish_task","id":"t1","owner":"oakprow","version":1,"outcome":"done"}
{"op":"release_task","id":"t2","owner":"oakprow","version":1}
```

## Licence
This version is source available, under your choice of [PolyForm Small Business 1.0.0](https://github.com/oakprow-labs/harbormaster/blob/v0.2.0-alpha.1/LICENSE-SMALL-BUSINESS.md) or [PolyForm Noncommercial 1.0.0](https://github.com/oakprow-labs/harbormaster/blob/v0.2.0-alpha.1/LICENSE-NONCOMMERCIAL.md) (`PolyForm-Small-Business-1.0.0 OR PolyForm-Noncommercial-1.0.0`). Neither is an OSI-approved licence. Use that fits neither needs separate terms from the copyright owner.

`0.1.0-alpha.1`, and every commit before this change that carried the Apache License 2.0 with Anti-Hypocrite Exclusion, stay under [that licence](https://github.com/oakprow-labs/harbormaster/blob/v0.1.0-alpha.1/LICENSE).

## Runs before the release
Four runs on December 22, 2026 used a server built from commit `aeebdd1` on Postgres; in code, this release differs from it only in version numbers and the exact pins between our crates. In each, a team of agents worked across three repositories. The first three lasted about 45 minutes: the real tasks ended after 13 to 20 minutes, and scripted clients carried the load to the end.

- **Normal run:** passed. All 9 tasks done, and no task was held by two workers.
- **Workers killed:** passed. Four workers were killed holding a task; each task was taken over after its claim ended, and finished. An earlier kill run did not pass, because the test machine's own build queue kept a dead worker's slot, not because of the server; that was fixed and the run repeated.
- **Server restarted:** passed. Stopped cleanly once and killed once, with claims live; nothing acknowledged was lost and work went on. Workers saw dropped connections and retried.
- **6 hours, autonomous:** passed. The agents did all 26 real tasks, the last after 4 hours 56 minutes; from then on only the scripted load ran. No task was held by two workers. There were 4,053 claims, nearly all by scripted clients; 1,488 of them took over a claim that had ended, all by scripted clients and all through the run. The database grew from 7.2 to 9.4 MiB with 1,568 tasks and 3,507 notes on it. Open files stayed level.

**Memory in the 6-hour run:** the server used less than 29 MiB for the first hour and a half, stepped up by about 12 MiB at 2.3 hours, peaked at 46 MiB, and averaged 34.7 MiB in both the middle and the last third. The test stopped reading all notes at once after 3.3 hours, so this run alone cannot rule out a slow rise.

**A separate test for a leak**, on the same day: a first attempt was mostly inconclusive: memory swings under constant load, and in a quiet spell of about 15 seconds after 400 clients had listed all tasks and left, the server still held 53 MiB. A second one measured after the load had gone, with only small calls running: four rounds of full load, each followed by a calm spell, about 4 minutes on each of two boards, with 6 and 9 times the requests of the 6-hour run in total. Each time memory came back to 19 to 21 MiB. It did the same after four rounds of 400 clients that connected, listed all tasks and left. No leak per request, per write or per connection was found. A slow leak that depends only on time was not tested beyond the 6-hour run. A server that gets no calls at all may keep the memory of its last large replies for longer.

**Large lists take memory.** A caller that asks for every task or every note gets all of them in one reply, and the server holds several copies while it builds it. With 3,000 tasks and about 6,800 notes on the board, memory peaked at 85 MiB with one caller reading everything over and over, and at 152 MiB with four at the same time; it came back down after the reads stopped, while small calls went on. There is no limit on the size of a list or search reply yet.

None of these runs, nor the memory tests, used Turso. There has been no 12-hour soak for this release.

# 0067. A task can wait for other tasks

Status: proposed, 2026-12-24. Updates ADR 0043 and 0063.

## Context
- Whoever splits work into tasks has to hold back the later ones by hand and watch for the earlier ones to finish.
- [GRAPH.md](../GRAPH.md) plans a table of links of many kinds. "This has to be done first" is the kind that is needed now.

## Decision
**A link** says that a task waits for another one, its blocker. Links are rows of a new table, `task_blockers (task, blocker)`. A blocker counts as finished only when it is `done`. If it is `failed`, the task goes on waiting.

**An open task that waits is reported as `waiting`.** That is a fifth word beside the four of [ADR 0043](0043-task-lifecycle.md). It is worked out on every read and never stored, so it cannot be out of date:

```sql
CASE WHEN tasks.state = 'open' AND EXISTS (
  SELECT 1 FROM task_blockers l LEFT JOIN tasks d ON d.id = l.blocker
  WHERE l.task = tasks.id AND COALESCE(d.state, 'missing') <> 'done')
THEN 'waiting' ELSE tasks.state END
```

- `list_tasks` with the state `open` leaves such tasks out, and with `waiting` it lists them.
- Nothing is written on a task when its last blocker is done. Its version and `updated_at` stay.
- Every task shows `blocked_by`: the id and the state of each blocker, in byte order of the ids. The state is the one that `get_task` gives for it, so it can be `waiting` too. It is `missing` if someone deleted the row by hand, and the task waits.
- A read is still one statement, so a task and its blockers are from one moment.

**Links are given when the task is made**, and every blocker has to exist by then. So a new task can only wait for older ones, and no two tasks can wait for each other, however long the chain between them is. A link can be removed but not added later.

**This is built in steps:**

| Step | What |
|---|---|
| 1, this change | the table, the state `waiting`, and the links in snapshots and backups |
| 2 | `create_task` takes `blocked_by`, and `remove_blocker` takes a link away |
| 3 | a task that waits cannot be claimed |
| 4 | the requests, the client library and the MCP tools |

Steps 1 to 3 belong together. Until the third, `waiting` is only shown, and a claim of such a task still wins.

**Schema number 4** ([ADR 0059](0059-schema-number.md)) creates the table. The statement is safe to repeat, so an upgrade that was cut off on Turso is completed at the next start. On a database that has not been upgraded, `get_task` and `list_tasks` fail with "no such table: task_blockers"; the server upgrades before it serves. On Postgres every statement that uses both tables takes `tasks` first, as an upgrade does, so the two cannot deadlock.

**Snapshot, restore and the backup file** carry the links ([ADR 0063](0063-backup-file.md)):
- A `Snapshot` has them as rows, in `links`. Its tasks are as they are stored: `open` and not `waiting`, with an empty `blocked_by`. `restore` refuses a task that is not, as `invalid`, because it would lose what only a reader sees.
- In the file they are in the line of the task that waits: `"blocked_by":["t1","t2"]`, or `[]`. The format is still 1, and `schema` is 4.
- Files with schema 2 and 3 can still be read. A blocker in one of them is refused, and so is a blocker that a task names twice.
- A database that has only links is not empty, so `restore` refuses it.

## Breaks
What older versions do after the upgrade:

| Version | A database with schema 4 | A backup file with schema 4 |
|---|---|---|
| `0.2.0-alpha.2` | refuses it and changes nothing: "this database has schema 4; this harbormaster knows up to 2; use a newer one" | refuses it before it touches a database |
| `0.1.0-alpha.1`, `0.2.0-alpha.1` | **opens it**, because they do not read the number, and ignores every link | has no `restore` |

- To go back to `0.2.0-alpha.2`, restore a backup made before the upgrade.
- A program that expects four states meets a fifth. `harbormaster-mcp` already answers `task_claim` for a state it does not know with "is already waiting" and sends no claim, and the dashboard lists such a task under "Other".

## Rejected
- Storing `waiting`: whoever finishes a blocker would have to update the tasks behind it. On Postgres, two blockers that finish at once do not see each other, and the task would wait for ever.
- The word `blocked`, because the dashboard already has a section "Waiting" for questions to a person. That is the title of a section on one page and can change; the word here is read by programs.
- Failing a task when its blocker fails: one failure would end a whole chain.
- Adding a link to a task that is there: it needs a search for circles and a lock around it. A worker that finds something missing can make a new task that waits for it. Adding this later changes nothing that is stored.
- Foreign keys: Postgres enforces them, Turso by default does not.
- The whole table of GRAPH.md now: it has columns that nothing uses yet. One statement can copy these rows into it.
- A line of its own in the backup file for each link, as limits have: a person who reads the file would have to look in two places to see what a task waits for.
- The links on the tasks of a `Snapshot`, as a reader sees them: with the states of the blockers it would hold things that are not rows, and a restore would have to work them out again to compare.

## Consequences
- A list reads more. With 10,000 tasks (unoptimised build, median of five, a small shared machine):

| | Turso | MVCC | Postgres |
|---|---|---|---|
| before | 43 ms | 61 ms | 17 ms |
| no links | 112 ms | 165 ms | 38 ms |
| a link on every task | 555 ms | 646 ms | 47 ms |

- A list of the `waiting` tasks alone is slower than the whole list, because it works out the state of each task twice. With 10,000 tasks that all wait for one that is open it took 633 ms on Turso, 668 with MVCC and 65 on Postgres, where the whole list took 465, 498 and 48 (measured in another run than the table: unoptimised build, median of five, the same machine).

- `get_task` gives one row for each blocker, each with the brief. A brief of 32,000 bytes with 100 blockers took 9 to 20 ms on Turso and 2 to 4 on Postgres.

Known limits:
- Nobody is told when a task is ready. Workers still ask.
- A failed blocker holds up everything behind it until its link is removed.
- A row that was deleted by hand leaves its links. A backup file has no line for a task that is gone, so the links of that task are not in it; a link that others have to it is.
- A backup file that was changed by hand can make tasks wait for each other. Removing one of the links ends that.

Tests: `crewlog/tests/links.rs` (every state of a blocker, 25 random boards on each database against the same rule written a second time, a restore from each database into each other), `restore.rs`, `snapshot.rs`, `repo_limits.rs` and `schema_version.rs`, all on Turso, MVCC and Postgres; the unit tests in `crewlog/src/schema.rs` for `kill -9` around each statement of the upgrade; `harbormaster/tests/backup.rs` for the file.

Sources: [GRAPH.md](../GRAPH.md) (a task is unblocked when what blocks it is `done`); PostgreSQL, [transaction isolation](https://www.postgresql.org/docs/18/transaction-iso.html) (each statement at `READ COMMITTED` sees what was committed before it began); SQLite, whose form Turso takes, [foreign keys](https://sqlite.org/foreignkeys.html) ("Foreign key constraints are disabled by default").

Revisit:
- Reading the links in a second statement of one transaction, if lists get slow. No caller would notice.
- Adding links later, if workers often need it.

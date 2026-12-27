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

Edit (2026-12-24): step 2, how links are made and taken away.

Edit (2026-12-24): `NewTask` has `blocked_by`, the ids of the blockers. The task and its links are written in one transaction, or not at all. A creation without blockers is still one statement. What is checked, in this order:
1. **The request alone**, as `invalid`: more than 100 blockers, one of them twice, the task's own id, or U+0000.
2. **The id has a task.** The answer is `created: false` or `already_exists`, as in [ADR 0071](0071-create-a-task-with-its-brief.md), and nothing changes. The blockers are not compared, because a link may have been taken away since.
3. **The id is still in a link**, because someone deleted a task by hand. The new code word is `has_links`: `t1 is in links that a deleted task left: b waits for t1, t1 waits for a; remove them first`. At most five links are named. Without this, the new task would wait for others or hold them up because of links that nobody gave it. `insert_task` refuses such an id too.
4. **A blocker does not exist.** The code is `no_such_task`, and the text names the first one that is missing.

Edit (2026-12-24): `Store::remove_blocker(id, blocker) -> bool` takes one link away, whatever state the two tasks are in. `false` means that there was no such link. The task does not change: its version and `updated_at` stay, as they do when a blocker is done.

Edit (2026-12-24): On Postgres the transaction has the two time limits of a claim ([ADR 0066](0066-a-repo-can-limit-its-claims.md)). A creation that waits 5 seconds for a lock gives `Busy` and has written nothing, and a program that stops in the middle of one loses its connection after 3 seconds.

Edit (2026-12-24): Whoever has their own `Store` in Rust must add `remove_blocker`.

Edit (2026-12-24): rejected for step 2:
- Writing the links after the task: a program that is killed in between leaves a task that looks ready.
- Taking a blocker that does not exist yet: a misspelled id would hold the task up for good, and tasks could wait for each other.
- Comparing the blockers when a request is repeated: a retry would be refused once a link was taken away.
- Any number of blockers: one creation could keep a server's only writer busy for as long as the caller likes. Raising the limit later breaks nobody.
- Dropping a blocker that is named twice without a word: it can be a slip for another id. Allowing it later breaks nobody.
- A higher version after `remove_blocker`: a claim by someone who read the task just before would fail for no reason.

Edit (2026-12-24): what step 2 costs. A creation with a brief of 32,000 bytes on a board of 10,000 tasks (unoptimised build, median of 30, a small shared machine):
| Blockers | Turso | MVCC | Postgres |
|---|---|---|---|
| none | 12 ms | 24 ms | 0.5 ms |
| 1 | 14 ms | 25 ms | 0.6 ms |
| 10 | 16 ms | 26 ms | 0.7 ms |
| 100 | 30 ms | 74 ms | 1.7 ms |

Edit (2026-12-24): Every creation looks for its id in all links, as there is no index on `blocker`. With 10,000 links that adds 5 ms on Turso, 13 with MVCC and 0.5 on Postgres.

Edit (2026-12-24): Known limits of step 2:
- On a Postgres database whose default isolation level is `SERIALIZABLE`, creations without blockers by two stores without `hold()` can fail with "could not serialize access", as ADR 0066 says for tasks in a repo. Nothing is written, and asking again is safe.
- A Rust caller that called `hold()` and drops the future of a creation halfway can lose its lock until its next write, as with a claim. The server drops none.

Edit (2026-12-24): tests for step 2: `crewlog/tests/links.rs` (every refusal, 99, 100 and 101 blockers, 360 random calls on each database, a call that is given up after each of its steps), `links_crash.rs` (`kill -9` during creations), `claim_races.rs` (creators of one task with different blockers, a chain and a circle whose tasks are all made at one moment, two Postgres stores at three isolation levels), `hold_pg.rs` (a creation that fails keeps the lock), `crewlog/src/schema.rs` (no deadlock with an upgrade) and `harbormaster/tests/commands.rs` (a board with links moves between any two databases).

Revisit: an index on `blocker`, if boards keep tens of thousands of links. It is a new schema number and breaks nobody.

Edit (2026-12-26): "no such table: task_blockers" are Turso's words; Postgres says that the relation does not exist. From step 2 on, `insert_task` and `create_task` read the links too, so on a database that has not been upgraded they fail in the same way.

Edit (2026-12-26): beside the ones that the status line names, this record updates [ADR 0060](0060-refusal-codes-and-portable-text.md), [ADR 0065](0065-a-task-for-someone-is-kept-for-them.md) and [ADR 0066](0066-a-repo-can-limit-its-claims.md), from step 3 on.

Edit (2026-12-26): step 3, a task that waits cannot be claimed or taken over.

Edit (2026-12-26): The rule is part of the one statement that makes a claim, beside those for the assignee ([ADR 0065](0065-a-task-for-someone-is-kept-for-them.md)) and for the limit of the repo ([ADR 0066](0066-a-repo-can-limit-its-claims.md)), and it is the same text as in the `CASE` above. So no one can begin a task between a check and the claim. `reclaim_expired` has it too.

Edit (2026-12-26): The refusal has the code `waiting` and names the blockers that are not `done`, at most five: `t5 is waiting for t1 (claimed), t2 (failed)`. Nothing changes.

Edit (2026-12-26): **If several things are in the way, the first of these is reported:**
| | Answer | Why it comes here |
|---|---|---|
| 1 | `false`: another version or state, or a lease that has not ended | The caller has an old picture of the task. It has to read it again first. |
| 2 | `not_for_you` | It holds until someone assigns the task again. No waiting helps this caller. |
| 3 | `waiting` | A free place in the repo would not help. |
| 4 | `repo_full` | It is the only thing left, so a free place does help. |
- The server still asks for the brief before all four.
- `not_for_you` no longer means that another name would have won: the task can wait as well.
- Renewing, finishing, releasing, assigning and writing notes do not look at the links. So whoever holds a task that waits can go on with it, and once it is released it is `waiting` again.
- Only a few claims are held on a task that waits: those that an older version made, which ignores links, and those in a database or a backup that someone changed by hand. Such a claim cannot be taken over when its lease ends. It is refused as `waiting` until the blockers are done or the links are removed.

Edit (2026-12-26): **No new lock on Postgres.** A claim goes by what was committed before its statement began, and it does not wait for someone who is just finishing a blocker. An old picture can only refuse a claim that would now win, never let one through too early, because `done` is final and a task gets no new links after it is made. Whoever changes one of these two needs a lock here.

Edit (2026-12-26): If the last blocker is done after the claim lost and before the reason is read, the answer is `false`, or `repo_full` if the repo has no place left at that moment. After `false` the caller sees a task that is `open`, and asking again wins.

Edit (2026-12-26): Until step 4, `harbormaster-mcp` reads the task first and answers "is already waiting" without sending a claim.

Edit (2026-12-26): rejected for step 3:
- `false` without a reason: a worker could not tell a task that someone else took from one that is not ready, and would read it again to find out.
- A check in a statement of its own before the claim: one more read for each claim, and the task can change in between.
- `waiting` before `not_for_you`: a worker would come back for a task that it can never have.
- `repo_full` before `waiting`: a worker would wait for a place that does not help it.
- Locking the rows of the blockers in the claim: finishing a blocker and claiming what waits for it would hold each other up, and the answer would be no safer.
- Letting a takeover through, because the task had begun already: a worker would go on with a task whose blocker is not done, which is what a link forbids.

Edit (2026-12-26): what step 3 costs. A claim on a board of 10,000 tasks that all have as many blockers as the table says (unoptimised build, a small shared machine, before and after in turn). Each range is the lowest and the highest median of three runs of 200 claims, in ms:
| Blockers of each task | Turso before | after | MVCC before | after | Postgres before | after |
|---|---|---|---|---|---|---|
| none | 4.7–7.0 | 5.0–5.9 | 4.5–6.8 | 4.8–6.0 | 1.1–2.4 | 0.7–1.2 |
| 1, done | 4.7–7.0 | 5.2–8.0 | 4.6–6.1 | 3.9–8.0 | 1.1–3.0 | 1.0–1.3 |
| 1, done, a takeover | 4.7–7.0 | 5.1–7.0 | 3.0–6.9 | 4.8–5.1 | 1.0–2.1 | 1.0–1.1 |
| 10, done | 4.7–7.0 | 6.9–7.0 | 3.2–7.0 | 3.5–5.1 | 0.5–2.0 | 1.1–1.7 |
| 100, done (300 tasks) | 3.1–6.0 | 5.6–6.9 | 4.5–8.0 | 6.5–10.0 | 1.1–2.6 | 1.3–2.8 |
| 1, open: now refused | 4.6–5.0 | 3.6–8.6 | 4.5–6.1 | 3.5–3.6 | 1.0–1.1 | 0.2–0.4 |

Edit (2026-12-26): So on this machine a claim costs about the same as before up to 10 blockers, and with 100 it can take 1 to 3 ms longer. The rule looks only at the links of the one task and finds each blocker by its id, so the size of the board hardly matters.

Edit (2026-12-26): Postgres does so only once it has [statistics](https://www.postgresql.org/docs/18/routine-vacuuming.html#VACUUM-FOR-STATISTICS) of the two tables. Just after a restore it has none until autovacuum has analysed them, and until then a claim of a task that has blockers reads the whole of `tasks`. That adds about 0.5 ms with 10,000 tasks and 5 to 6 ms with 100,000. Running `ANALYZE` after a restore ends it at once.

Edit (2026-12-26): tests for step 3: `crewlog/tests/links.rs` (a blocker in each state for claims and takeovers, every other reason beside this one, what a holder can still do, 25 random boards on each database against the rule written a second time), `claim_races.rs` (a blocker that is done, fails or loses its link while five others claim, workers that ask for every task of a chain and a diamond, two Postgres stores at three isolation levels), `claim_crash.rs` (`kill -9` while a program works through a chain), `crewlog/src/schema.rs` (no deadlock with an upgrade) and `harbormaster/tests/server.rs` (the refusal on the wire).

Revisit: a request that gives a worker the next task that is ready, if many workers ask in vain. It breaks nobody.

Edit (2026-12-26): statistics do not always end it. Postgres 16.2 can still join the two tables by reading the index of `tasks` from the lowest id up to the blocker (a merge join). This happened when the statistics were made while every blocker was among the 20 lowest ids and a later task waited for the highest one: about 1 ms with 10,000 tasks instead of 0.02 ms. With 100,000 tasks one run of this saw 11 to 12 ms, and another did not get the merge join. Nothing is wrong in the answer, only the time.

Edit (2026-12-24): step 4 without the MCP tools: links in the server and the client library.
- **`create_task` takes `blocked_by`**, a list of ids. Left out, `null` and `[]` mean none. Everything else is as in step 2: what is refused, in which order, and that the task and its links are written together.
- **`remove_blocker {id, blocker}`** answers `{"removed": bool}`. Both ids must be there, and a field that the server does not know is a bad request ([ADR 0076](0076-create-task-refuses-unknown-fields.md)).
- **`get_task` and `list_tasks` show `blocked_by` on every task**, as `[{"id":"t1","state":"done"}]`, or `[]`.
- The refusal of step 3 goes out like every other, with its text and the code `waiting`.
- In the client library, `NewTask` and `Task` have `blocked_by`, and there are a type `Blocker` and a method `remove_blocker`. The client sends `blocked_by` only if it names a task, so it can still make a task without blockers on an older server.

Edit (2026-12-24): older versions, tried with programs built from `0.2.0-alpha.2` and from this change:
| Client | Server | What happens |
|---|---|---|
| library, `0.2.0-alpha.2` | this one | Its list of `open` tasks has none that waits. A claim by id is refused as `waiting`, with the text that names the blockers. It ignores `blocked_by`. |
| `harbormaster-mcp`, `0.2.0-alpha.2` | this one | `task_list` with `open` has none that waits. `task_claim` says `t3 is already waiting` and sends no claim. |
| library, this one | `0.2.0-alpha.2` | `create_task` with blockers gives the error ``unknown field `blocked_by` ``, and no task is made. `remove_blocker` gives `unknown variant`. |

Edit (2026-12-24): `insert_task` ignores a `blocked_by`, as it ignores every field that it does not know. Its task is `open` at once.

Edit (2026-12-24): rejected for the requests:
- Sending the task without its blockers when the server is too old: it would look ready, and nobody would learn that it is not.
- Only the ids in the replies: whoever reads a task would have to read each blocker to see what is missing.
- Leaving `blocked_by` out of `list_tasks`, as the brief is: whoever plans needs the links of the whole board, and would have to read every task.
- Naming all blockers in the refusal, or in a field beside its text: `get_task` has them all. Such a field can be added later and breaks nobody.
- `expected_version` in `remove_blocker`: a link does not depend on the version of its task, and taking the same one away twice does no harm.

Edit (2026-12-24): sizes and a limit of the requests:
- For 10,000 tasks with short ids, `list_tasks` sent 2.07 MB in `0.2.0-alpha.2`. Now it sends 2.23 MB without links and 2.56 MB with one link for each task.
- 100 blockers with ids of 1,024 bytes and a brief of 32,768 fit in one request line of 1 MiB, even if JSON writes each of their bytes with six: that is about 810 KB.
- An id with U+0000 in `remove_blocker` gives `false` on Turso and a storage error on Postgres, as in every request that only looks for an id (ADR 0060). Nothing changes.

Edit (2026-12-24): tests for the requests: `harbormaster/tests/server.rs` (99, 100 and 101 blockers, every refusal, wrong types, what `0.2.0-alpha.2` sends), `queue.rs`, `commands.rs` (links made, moved and taken away on Turso, MVCC and Postgres), the unit test in `harbormaster/src/server.rs` that every write goes through the one writer, `client/tests/client.rs` and `client/tests/wire.rs`.

Edit (2026-12-25): one more known limit. The dashboard reads at most 16 MiB of `list_tasks` ([ADR 0072](0072-dashboard-shared-copy.md)). A link with short ids adds about 33 bytes to that reply, so a board on which every task has 100 blockers would pass the limit at about 5,000 tasks. This is worked out from the sizes above and was not run.

Edit (2026-12-26): beside the records named above, this one also updates [ADR 0071](0071-create-a-task-with-its-brief.md), from step 2 on, and [ADR 0076](0076-create-task-refuses-unknown-fields.md), from step 4 on.

Edit (2026-12-25): step 4, the MCP tools and the skill.
- `task_create` takes `blocked_by`, and a new tool, `task_unblock {id, blocker}`, answers as `remove_blocker` does. That makes fourteen tools.
- `task_get` and `task_list` show `blocked_by` on every task, and `task_list` filters by `waiting`.
- `task_claim` of a waiting task sends the claim, so that the reason and its place before or after the other reasons are the server's. The text names the blockers that are not `done`, at most five; `task_get` shows all of them.
- `task_assign` of a waiting task at an old version says that the version is another one, as for an open task.
- The skill says how to order tasks, what a worker does with a task that waits, and when a link may be taken away.

Edit (2026-12-25): with a server of `0.2.0-alpha.2`, `task_create` with `blocked_by` makes no task, and it and `task_unblock` say to upgrade the server. `task_list` with `waiting` is an empty list.

Edit (2026-12-25): rejected for the MCP tools:
- Removing a link with an argument of `task_assign`: that tool needs `expected_version` and changes whom a task is for, so one call would have two meanings. A tool more costs some context in every session.
- An error for `{"removed":false}`: repeating a call whose answer was lost would look like a failure.
- Writing the refusal of a claim in the MCP server from the `blocked_by` it has read: it could be out of date, and it would come before `not_for_you`.
- Leaving out an empty `blocked_by`: the replies of the tools and of the server would differ, and every other field of a task is always there.

Edit (2026-12-25): tests for the MCP tools: `mcp/tests/spec.rs` (the lines sent and the answers, older servers, bad arguments), `mcp/tests/mcp.rs` (a task with two blockers, one of which fails, against the real server), `no_server.rs` and `skill.rs`.

Edit (2026-12-27, PR #PRNUM): what the consequences above say of a slow list of the `waiting` tasks is partly out of date. It is no longer true of every board that this list is slower than the whole one, because only open tasks are now asked whether they wait: with 500 of 110,000 tasks having a link it took 59 ms where the whole list took 477 (156 and 727 with MVCC, 13 and 466 on Postgres; debug build). The figures of 633, 668 and 65 ms were not measured again. On Turso the list no longer works out the reported state of each task: its one statement asks in the condition whether an open task waits, once for the tasks and once for their links. Postgres still asks twice. Where nearly every task is unfinished, the lists of open and of waiting tasks on Turso became slower: with 20,000 tasks that each wait for the next, `waiting` went from 1441 to 1569 ms and `open` from 688 to 751. The first "Revisit" is done in another form: the links are read as rows of their own in the same statement, on Turso only.

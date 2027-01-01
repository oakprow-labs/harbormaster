# 0066. A repo can limit how many of its tasks are claimed at once

Status: proposed, 2026-12-24. Updates ADR 0060, 0063 and 0065.

## Context
- Nothing limits how many tasks of one repo are claimed at once, and nothing can pause a repo.
- The server sees claims, not workers. A name proves nothing yet, so it cannot count workers.

## Decision
**What counts.** A task of the repo that is claimed and whose lease still runs (`now < lease_until`). A claim that `0.1.0-alpha.1` stored without a lease counts until its owner ends it. A task without a `repo` never counts.

**Where the limit is.** A new table, `repo_limits (repo, max_claims)`. No row is no limit, and 0 pauses the repo.

**The limit is a part of the one statement that claims or takes over**, on both databases:

```sql
AND NOT EXISTS (SELECT 1 FROM repo_limits l WHERE l.repo = tasks.repo
  AND l.max_claims <= (SELECT COUNT(*) FROM tasks c WHERE c.repo = l.repo
    AND c.state = 'claimed' AND (c.lease_until IS NULL OR c.lease_until > :now)))
```

- On Turso this is enough. Writes run one after the other, also with MVCC and from several connections.
- On Postgres it is not. Two claims at once do not see each other, and each could take the last place. So a claim is now a short transaction: it locks the row of the repo's limit, runs the statement and commits. It is `READ COMMITTED` whatever the database's default is, so the statement counts what was committed while it waited. A server writes on one connection (ADR 0058) and would not need the lock; it is for programs that use `crewlog` without `hold()`.
- If the task is not there when the lock is asked for, the claim wins nothing and the statement does not run. It could see a task that was made in between, and would claim it with no lock. If the task is there, its repo is known, since that never changes.
- Only claims and takeovers in the same repo ask for the same lock, and only if it has a limit. But a server has one writer, so while its claim waits, all its other writes wait too.
- So nobody can keep the lock for long. If a program stops in the middle of a claim, Postgres ends its connection after 3 seconds, and nothing of that claim is written. Whoever waits then goes on. A claim that waits for one lock for 5 seconds gives `Busy`, has written nothing, and can be asked again.
- A claim that fails is rolled back before its error goes out, and so is an upgrade or a restore. If its transaction stayed open until the next write, a database with an `idle_in_transaction_session_timeout` of its own would end the connection, and the lock of `hold()` with it.

**The answer** to a claim that would have won with a place left is a refusal with the new code word `repo_full`: `web is full: 2 claimed, the limit is 2; the next lease ends at 1766275500`. The last part is left out if no claim there has an end. For a limit of 0 it is `web is paused: its limit is 0`.

- The reasons come in this order: a wrong version or state gives `false`; then `not_for_you` ([ADR 0065](0065-a-task-for-someone-is-kept-for-them.md)); then `repo_full`.
- Until now a code meant that asking again will not help ([ADR 0060](0060-refusal-codes-and-portable-text.md)). This one passes by itself. The sentence is now "asking again at once will not help; the text says what has to change".

**Renewing, finishing and releasing never look at the limit.** A lower limit ends no claim. It keeps new ones out until enough have ended.

**Two new operations in `Store`:**
- `set_repo_limit(repo, limit: Option<i64>)`. `None` takes the limit away. A limit below 0, or a repo name that `create_task` would refuse, is `invalid`. The repo needs no task yet.
- `list_repos(now) -> Vec<Repo>`: every repo that has a limit or a task that is not finished, in byte order, each with its `limit` and how many are `claimed`.

There is no request or command for them yet. They come in the next change. The refusal needs nothing new: the server, the client library and `harbormaster-mcp` pass it on.

**Schema number 3** ([ADR 0059](0059-schema-number.md)) creates the table. The statement is safe to repeat, so an upgrade that was cut off on Turso is completed at the next start. On Postgres the upgrade locks `notes` and `tasks` before it, and a claim uses `tasks` before `repo_limits`, so the two cannot deadlock.

**Snapshot, restore and the backup file** carry the limits ([ADR 0063](0063-backup-file.md)):
- After the notes comes a line for each limit, `{"repo_limit":{"repo":"web","max_claims":2}}`, and the last line counts them in `repo_limits`. The format is still 1, and `schema` is 3.
- Files with schema 2 can still be read; they have no limits.
- A limit below 0 is refused, as `set_repo_limit` refuses it.
- A database that has only limits is not empty, so `restore` refuses it.

## Breaks
What older versions do after the upgrade:

| Version | A database with schema 3 | A backup file with schema 3 |
|---|---|---|
| `0.2.0-alpha.2` | refuses it and changes nothing: "this database has schema 3; this harbormaster knows up to 2; use a newer one" | refuses it before it touches a database |
| `0.1.0-alpha.1`, `0.2.0-alpha.1` | **opens it**, because they do not read the number, and ignores every limit | has no `restore` |

- To go back to `0.2.0-alpha.2`, restore a backup made before the upgrade.
- Whoever has their own `Store` in Rust must add the two operations.
- A program that gives up for good at every error with a `code` would also give up on `repo_full`.

## Rejected
- Counting names of workers: helpers that share a name would count as one.
- A counter that is stored: nothing runs when a lease ends, so it would be wrong from that second on.
- Reading the count before the claim, in a statement of its own: another claim could come in between.
- The statement alone on Postgres, exact only for a store that called `hold()`. Two programs that share a database would pass the limit without a sign.
- No limit on the time a claim may stand still or wait. A program that is paused at the wrong moment would stop every write of a server, and leases would run out.
- A lock on the whole table: one claim that hangs would hold up the claims of every repo until it is ended. This is also why `set_repo_limit` takes none (see the second limit below).
- `SERIALIZABLE` transactions: a claim could fail for a reason that is not its own, and would need a retry.
- `false` with no reason: the caller would take it for a lost race and try the next task of the same repo.
- Refusing renewals, or ending claims, when a limit is lowered: work that is half done would be lost.
- A limit in the server's start options: a restart for each change, and a backup would not have it.

## Consequences
- Each claim on Postgres is now four round trips and not one.
- A server that stands still for 3 seconds in the middle of a claim loses its connection and with it the lock on its database. Its next write takes the lock again, as after any lost connection (ADR 0058).
- In the same way, a Rust caller that called `hold()` and drops the future of a claim halfway can lose its lock until its next write; the server drops none.
- In a repo with a limit, a claim reads the whole table `tasks` to count, as there is no index. With 10,000 finished tasks, a claim took 3.7 ms at the median and not 3.0 on Turso, 4.6 and not 2.9 with MVCC, and 1.6 and not 1.0 on Postgres (100 claims each, in one run on a small shared machine).
- What a refusal says is read just after the claim. If a place became free in between, the answer is `false`.
- On Turso that read counts claims, so it runs on the threads of the lists and counts ([ADR 0089](0089-long-reads-on-their-own-threads.md)). A refused claim can wait there behind long lists, and the writes of a server wait with it.

Known limits:
- **Each renewal that comes too late can put a repo one claim over its limit.** A renewal with the time of the last second of its lease can be written after a claim that already saw the lease as ended. With a limit of 2, two such renewals beside two new claims make 4. The server takes the time when a request arrives and then queues it, so each of them needs two requests in the same moment around the end of a lease. Programs that share a database without a server need clocks that agree, for the same reason.
- With several Postgres stores and no `hold()`: claims that are being written while a repo without a limit gets one do not wait for each other, so they can pass it.
- A worker that lost its lease and works on is not counted.
- There is no authentication yet, so any program that can write to the database can change a limit.

Tests: `crewlog/tests/repo_limits.rs` (the rules, the second a lease ends, 1,000 random calls, a lock that is not given back, a program that stops in a claim), `claim_races.rs` (claims and takeovers at once, claims of tasks that are being made, two Postgres stores at three isolation levels), `hold_pg.rs` (a claim's time limits end with it, and one that fails keeps the lock), `restore.rs`, `snapshot.rs` and `schema_version.rs`, all on Turso, MVCC and Postgres; the unit tests in `crewlog/src/schema.rs` for `kill -9` around each statement of the upgrade and for the older version's rule; `harbormaster/tests/backup.rs`, `queue.rs` and `server.rs`.

Sources: PostgreSQL, [transaction isolation](https://www.postgresql.org/docs/18/transaction-iso.html) (each statement at `READ COMMITTED` sees what was committed before it began), [row locks](https://www.postgresql.org/docs/18/explicit-locking.html#LOCKING-ROWS), [`lock_timeout`](https://www.postgresql.org/docs/18/runtime-config-client.html#GUC-LOCK-TIMEOUT) and [`idle_in_transaction_session_timeout`](https://www.postgresql.org/docs/18/runtime-config-client.html#GUC-IDLE-IN-TRANSACTION-SESSION-TIMEOUT).

Revisit:
- An index on `tasks`, if claims in a repo with a limit become slow. It is a new schema number and breaks nobody.
- Counting machines or workers, once something proves who is calling.

Edit (2026-12-26): a limit below 0 is refused in the board that `Store::restore` is given, too, not only in a file.

Edit (2026-12-26): `repo_full` passes by itself when enough claims have ended, or, for a paused repo, when the limit is raised or taken away.

Edit (2026-12-26): on the wire and from the command line. This is the next change that the Decision names.
- `set_repo_limit {repo, limit}` answers `{"ok": true}`. `limit` must be there: a number from 0 on, or `null` for none. `list_repos {}` answers `{"repos": [{"repo", "limit", "claimed"}]}`, in byte order, written in turns like the other lists ([ADR 0089](0089-long-reads-on-their-own-threads.md)). Both refuse a field they do not know ([ADR 0076](0076-create-task-refuses-unknown-fields.md)). A server without them answers `unknown variant` and changes nothing.
- A person uses `harbormaster set-repo-limit <127.0.0.1:port> <repo> <number|none>` and `harbormaster list-repos <127.0.0.1:port>`. Like `backup`, they ask the running server and exit 0, 1 or 2 ([ADR 0063](0063-backup-file.md)). A limit that is neither `none` nor a number from 0 on is a wrong command line, and nothing is sent.
- `list-repos` writes `web limit 2 claimed 1`, one line for each repo, so a person can read it and a script can split it at the spaces. An odd name is quoted and stays one word. An empty board gives an empty list, a remark on stderr and exit 0.
- **A hint for a name that is spelled differently.** `web` and `Web` are two repos, and a limit under the wrong one counts for nothing. So `set-repo-limit` first asks for the list. If the name is not in it but others are, it sets the limit all the same and then names the others, at most 20, on stderr.
- Agents get no tool for either, and the skill tells them never to change a limit.

Edit (2026-12-26): rejected for the requests and the commands:
- A missing `limit` read as `null`: a sender that misspells it would lift the limit.
- Refusing a limit for a name that is not in the list: a limit can be set before the first task.
- Guessing which name was meant: a rule for likeness can be wrong, and showing the names needs none.
- A table with a heading, or JSON, from `list-repos`: a script would have to skip the heading, a person would have to read JSON. Programs have the request.
- A tool for agents: the one that is stopped by a limit could raise it.
- The two requests in the client library: nothing here would use them there, since the commands send their own lines (ADR 0063). Adding them later breaks nobody.

Edit (2026-12-26): limits of the hint. It does not know a repo whose tasks are all finished and that has no limit, so it can ask about a name that is right. And a task that is made under a misspelled repo still gets no hint, and no limit of the real repo counts for it.

Edit (2026-12-26): tests for the requests and the commands: `harbormaster/tests/server.rs`, `harbormaster/tests/commands.rs` (on Turso, MVCC and Postgres, also after a `kill -9` and with a server that is too old) and `mcp/tests/skill.rs`.

Edit (2026-12-26): a new task gets the hint too. So the last sentence about the limits of the hint above, that a task under a misspelled repo gets none, no longer holds.
- **The rule and the words are those of `set-repo-limit`.** If the task's repo has no limit and no other unfinished task, but other repos have, `create_task` makes the task and answers `{"created": true, "hint": "is Web spelled right? It has no limit and no other unfinished task. The repos that have either: org/api, web"}`. The server and the command build the text from the same code.
- An older client reads `created` and ignores the rest. A newer client gets no `hint` from an older server.
- The client library has it as `Created::hint`, an `Option<String>`, and `task_create` of `harbormaster-mcp` as `hint` in its reply, only if there is one. The skill says what to do then. The repo of a task never changes ([ADR 0071](0071-create-a-task-with-its-brief.md)), so a wrong one is made again and the first is ended.
- In `Store`, `Created` has a new field, `new_repo`. The `INSERT` that makes the task works it out in its `RETURNING`, on both databases, so a create is still one statement. SQLite does not say whether a subquery there sees the row that was just added, so the rule leaves that row out by its id and the answer is the same either way. Only if it is true does the server ask for the list of repos, as a read beside the writer queue. If that read fails, the answer has no hint, because the task is made.

Edit (2026-12-26): rejected for the hint of a new task:
- `"new_repo": true` in the reply, without the names: agents have no tool that lists the repos, and each client would need a request and words of its own.
- The names as a list in the reply: each client would have to write the sentence. The list can be added later and breaks nobody.
- Refusing the task, or asking for a second request that confirms the name: the first task of every new repo would need it.
- Reading the list of repos before or after each create: a second round trip to Postgres for every task that has a repo.

Edit (2026-12-26): limits of the hint of a new task:
- The first task of a new repo gets it, and so does the next one in a repo without a limit whose tasks are all finished. It is a question and no error.
- A repeated create makes nothing and gets no hint. If the connection broke before the first answer, nobody sees it.
- On Turso the list for a hint is read on the threads of the lists and counts ([ADR 0089](0089-long-reads-on-their-own-threads.md)). A create that gets a hint can wait there behind long lists. The writer does not wait for it.
- Two tasks that are made at one moment by two Postgres stores without `hold()` do not see each other, so both can get it.
- A create in a repo now reads `tasks` until it finds another unfinished task of that repo, as there is no index. With 10,000 finished tasks and that one behind them all, it took 3.9 ms at the median and not 3.5 on Turso, 5.7 and not 5.0 with MVCC, and 0.9 to 1.4 and not 0.4 on Postgres (100 creates each, in two runs on a small shared machine).
- Because of that read, two creates at one moment can fail on a Postgres database whose default isolation level is `SERIALIZABLE`, if two stores without `hold()` make them: "could not serialize access". Nothing is written, and asking again is safe. A server has one writer, so its creates do not fail this way.

Edit (2026-12-26): tests for the hint of a new task: `crewlog/tests/repo_limits.rs` (also 300 random calls whose answer is worked out from the list before), `harbormaster/tests/server.rs`, `client/tests/wire.rs` and `client.rs`, `mcp/tests/spec.rs` and `skill.rs`. Sources: PostgreSQL, [`INSERT`](https://www.postgresql.org/docs/18/sql-insert.html) ("Only rows that were successfully inserted or updated will be returned"), and SQLite, whose form Turso takes, [`RETURNING`](https://sqlite.org/lang_returning.html) (a subquery there that reads the changed table "might depend on unspecified behavior").

Edit (2026-12-26): the hint of a new task also updates [ADR 0071](0071-create-a-task-with-its-brief.md) and [ADR 0076](0076-create-task-refuses-unknown-fields.md), beside the ones that the status line names.

Edit (2026-12-26): with [ADR 0067](0067-a-task-can-wait-for-other-tasks.md) there is one more reason. `waiting` comes after `not_for_you` and before `repo_full`.

Edit (2026-12-27): `tasks` has an index of its unfinished rows ([ADR 0151](0151-index-the-unfinished-tasks-by-repo.md)). A create, a claim in a repo with a limit and `list_repos` no longer read the ended tasks, so what is said above about reading the whole table no longer holds. The index needed no new schema number.

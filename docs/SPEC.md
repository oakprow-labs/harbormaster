# harbormaster spec

Status: draft, 2026-12-22. Every decision made while building goes in `docs/adr/` (numbered); this file says what the system is and does, the plan says how we get there.

## Goals
- A small server that records notes and hands out tasks, on top of a storage layer (`crewlog`) that works the same on embedded Turso and on Postgres.
- Few dependencies, plain SQL, no ORM (ADR 0001).
- Correct under concurrency and crashes: no task is claimed twice, no note is lost.

## Non-goals for 0.2.0
Authentication, clustering, a web UI that changes the board, power-loss testing. There is a view-only page (Dashboard, below).

## Components
- `crewlog` (library): the `Store` trait and two backends, `TursoStore` and `PgStore`.
- `harbormaster` (binary and library): a minimal server over a `Store`, with one internal writer queue so writes never collide (ADR 0002, point 6).
- `harbormaster-client` (library, `crates/client`): an async client for the server ([ADR 0021](adr/0021-client-library.md)).
- `harbormaster-mcp` (binary, `crates/mcp`): an MCP server on stdio that forwards to a running server ([ADR 0022](adr/0022-mcp-server.md)).
- `harbormaster-dashboard` (binary and library, `crates/dashboard`, not published): a view-only web page of the tasks, as a program of its own ([ADR 0070](adr/0070-dashboard-listener.md)).
- `harbormaster-waker` (binary and library, `crates/waker`, not published): starts a listed agent on its machine when an open task or a note is for it, and only while the task `harbormaster-waker-switch` is open. It does not run on Windows. [WAKER.md](WAKER.md) says how to use and stop it ([ADR 0155](adr/0155-who-is-woken-and-when-not.md), and [ADR 0157](adr/0157-commands-for-a-person-at-the-waker.md) for its commands).
- `harbormaster-atif` (library, `crates/atif`, not published): reads and writes logs of agent runs in the [ATIF 2](https://github.com/harbor-framework/atif) events format. It depends on no one agent program. The hand-written logs in `crates/atif/tests/data` show what a log holds. It skips and counts a line of more than 16 MiB or 100,000 JSON values, and does not write one. Nor does it write a line nested 128 levels or more. It never writes `null`. It also holds the two small files that describe a run, `about.json` and `end.json`, and makes files that only their owner can read (0600, folders 0700; not on Windows). Before text goes into a log, it masks the secrets it knows by their form or by the name before them, then cuts it; it cannot find every secret.
- `harbormaster-atif-writer` (binary and library, `crates/atif-writer`, not published): `harbormaster-atif-writer convert claude STREAM LOG` turns the saved output of `claude -p --output-format stream-json --verbose` into one such log, a new file only its owner can read (0600; not on Windows). STREAM has to be a plain file and LOG must not exist. It exits with code 0 once the log is written, and with 2 on wrong usage or if it fails; a log it could not write whole is removed, unless the program itself is killed: then the part stays, and has to be removed before the next run. The run is named after the STREAM file, without its ending. The last result in the stream says whether it completed or failed, and without one it is lost. A line without a time takes the one before it, or else the first time in the stream, or else the date of the file, and is marked as estimated. A last line that has no end and is no JSON is counted as cut. It keeps shell commands, pieces of their output and of the output of failed actions, the agent's own short texts, paths, and the first and last 100 bytes of up to 20 other arguments of a call, with the secrets it knows masked; it cannot find every secret. Prompts given to the run, its reasoning and system text are not read into the log. What the built-in write and edit tools are given, and what the read tool gives back, is left out, apart from error messages. File text can still appear in the log: in shell commands and their output, in error messages, in the agent's texts and in other arguments. Each subagent has a trajectory of its own, under the call that started it; the prompt given to it is not read. The end of background work is an action of its own. It remembers at most 256 subagents, and counts the lines of any further one as unknown. It counts lines of a type it does not know, and lines it cannot read: one over 8 MiB or 500,000 JSON values, or one that is no JSON object. `harbormaster-atif-writer clean LOGS` removes old logs from a folder that has a folder for each run, with `log.atif-e.jsonl` in it. A log is ended if its last whole line ends the main trajectory of the run its folder is named after, or if it has not changed for two days. Ended logs that last changed more than 14 days ago are removed, then the oldest until all ended logs and their flags have at most 1 GiB together. Only `log.atif-e.jsonl` and `flags.jsonl` are deleted, then the folder if that left it empty; nothing is removed through a link. A log that was written to after it was looked at stays, and one that somebody else removed counts as removed, so two runs of `clean` at once do no harm. A log that cannot be removed still counts towards the 1 GiB. If the program is killed after it removed a log and before it removed the folder, the empty folder stays. LOGS is refused if it is a link or its group or everybody may write to it, and such a run folder is left alone; who owns a folder is not checked. A small gap between these checks and the removal stays. It exits with code 0 once that is done, also if it removed nothing, and with 2 if a folder or log could not be dealt with. On Windows `clean` is refused, as is `follow`, a command still to come.
- `harbormaster-analyzer` (binary and library, `crates/analyzer`, not published): `harbormaster-analyzer check LOG` reads one such log and flags an action that keeps failing: `repeat-failure` after 4 failures with no success of it and no file change in between, `fix-loop` after 10 failures with no success of it, and `log-incomplete` when flags may be missing. It prints each flag as one line of JSON, then a summary. It exits with code 0 without flags, 1 with flags and 2 if the log cannot be read. No text in a log decides an outcome, and what it prints from a log is escaped and cut to 100 characters ([ADR 0163](adr/0163-the-analyzer-counts-failures-of-the-same-action-and-holds.md)).

## Data model
Spike C schema (battle-tested), minimal on purpose. Postgres uses `BIGINT` for times and `version`; Turso uses `INTEGER`. The columns marked "2" came with schema number 2 ([ADR 0062](adr/0062-times-and-task-columns.md)); all of them can be NULL and are NULL on older rows. Extensions (indexes, an edges table, vectors) each get their own ADR; one index is in.

`notes`, append-only and idempotent:
| Column | Type | Meaning |
|---|---|---|
| `id` | TEXT primary key | chosen by the writer; any text, a UUID by convention |
| `ts` | integer, not null | unix seconds, i64, by the writer's clock |
| `author` | TEXT, not null | who wrote it |
| `kind` | TEXT, not null | decision, handoff, observation, ... |
| `body` | TEXT, not null | the text |
| `task` | TEXT, 2 | the task the note belongs to: the one whose claim it was written under, or the one it was put on ([ADR 0081](adr/0081-notes-by-task.md)); NULL for a plain note |
| `received_at` | integer, 2 | unix seconds at which the note first arrived, by the server's clock |

`tasks`:
| Column | Type | Meaning |
|---|---|---|
| `id` | TEXT primary key | |
| `title` | TEXT, not null | |
| `state` | TEXT, not null | `open`, `claimed`, then `done` or `failed` ([ADR 0043](adr/0043-task-lifecycle.md)), or `cancelled` without being finished ([ADR 0068](adr/0068-a-task-can-be-cancelled.md)); a reader sees an open task that waits for another one as `waiting`, which is not stored ([ADR 0067](adr/0067-a-task-can-wait-for-other-tasks.md)) |
| `owner` | TEXT | NULL until claimed |
| `version` | integer, not null | starts at 0, +1 on each claim, reclaim, release, assignment, cancellation and reopen; a restore raises it further ([ADR 0063](adr/0063-backup-file.md)) |
| `lease_until` | integer | unix seconds at which the claim ends; NULL when nobody holds the task, and for a claim stored without a lease by `0.1.0-alpha.1` or older ([ADR 0019](adr/0019-claim-leases.md)) |
| `repo` | TEXT, 2 | what the task is about; `create_task` writes it, the next two and `brief`, and a restore copies them |
| `assignee` | TEXT, 2 | who the task is for: `pc` is for `pc` and every `pc/...`; NULL is anyone ([ADR 0065](adr/0065-a-task-for-someone-is-kept-for-them.md)) |
| `created_by` | TEXT, 2 | who made the task |
| `created_at` | integer, 2 | unix seconds at which the task was made |
| `updated_at` | integer, 2 | unix seconds at which the task was last made, claimed, taken over, released, assigned, finished, cancelled or reopened; a renewal does not change it |
| `brief` | TEXT, 2 | what to do, in full; `list_tasks` leaves it out |

`schema_version`, one row with `id` 1 ([ADR 0059](adr/0059-schema-number.md)):
| Column | Type | Meaning |
|---|---|---|
| `id` | integer primary key | always 1 |
| `version` | integer, not null | which changes to the tables this database has; now 6 |

`repo_limits`, since schema number 3 ([ADR 0066](adr/0066-a-repo-can-limit-its-claims.md)). A repo with no row has no limit:
| Column | Type | Meaning |
|---|---|---|
| `repo` | TEXT primary key | the `repo` of the tasks it is about |
| `max_claims` | integer, not null | how many of them may be claimed at once; 0 pauses the repo |

`task_blockers`, since schema number 4 (ADR 0067). One row for each link; the two columns are the primary key:
| Column | Type | Meaning |
|---|---|---|
| `task` | TEXT, not null | the `id` of the task that waits |
| `blocker` | TEXT, not null | the `id` of the task that has to be `done` first |

Schema number 5 changes no table: from it on a task can be `cancelled` (ADR 0068).

`task_ends`, since schema number 6 (ADR 0068). One row for each reopen: how the task had ended before it. `task` and `version` are the primary key:
| Column | Type | Meaning |
|---|---|---|
| `task` | TEXT, not null | the `id` of the reopened task |
| `version` | integer, not null | its version when it was reopened |
| `state` | TEXT, not null | `failed` or `cancelled` |
| `owner` | TEXT | who failed it; NULL for a cancelled one |
| `ended_at` | integer | its `updated_at` before the reopen; NULL if it ended before schema number 2 |

Beside the primary keys there is one index, `tasks_unfinished`: `tasks (repo)` where `state` is not `done`, `failed` or `cancelled` ([ADR 0151](adr/0151-index-the-unfinished-tasks-by-repo.md)). `migrate` makes it if it is missing, also in a database that has the schema number already. Note search scans `body` with `LIKE` (see ADR 0011).

## Store trait
Async. SQL is written once with `?` and rewritten to `$n` for Postgres.
- `migrate()`: create the tables if missing, upgrade an older database and write its schema number; make the index if it is missing. A database with a higher number than this version knows is `Error::Unsupported` and nothing changes (ADR 0059).
- `insert_note(&Note, now)`: `ON CONFLICT (id) DO NOTHING`, so a repeat insert is a no-op and `received_at` stays the first `now`.
- `get_note(id) -> Option<Note>`; `count_notes() -> i64`.
- `search_notes(keyword) -> Vec<Note>`: the keyword is plain text, matched anywhere in `body`, ignoring case (Turso: ASCII letters only; Postgres: the database's locale; ADR 0050); `%`, `_` and `\` are ordinary characters.
- `search_notes_pattern(pattern) -> Vec<Note>`: a SQL `LIKE` pattern for the whole body, ignoring case as `search_notes` does; `%` any run, `_` one character, `\` escapes. A separate, explicit operation, never the default (ADR 0011).
- `insert_task(id, title, now)`: starts as `open`, owner NULL, version 0; a repeated id is an error.
- `create_task(&NewTask, now) -> Created { created, new_repo }`: the same, with `created_by` and an optional `brief`, `repo`, `assignee` and `blocked_by`. If the id has a task with the same title, brief, repo and `created_by`, `created` is false and nothing changes; if one of them differs, it is refused as `already_exists` ([ADR 0071](adr/0071-create-a-task-with-its-brief.md)). `new_repo` is true if the task was made in a repo that `list_repos` did not give before, while it gave others: the name may be misspelled (ADR 0066). `blocked_by` names up to 100 tasks that must be `done` first. The task and its links are written in one transaction; if a blocker does not exist it is `no_such_task` and nothing is written ([ADR 0067](adr/0067-a-task-can-wait-for-other-tasks.md)).
- A new task, by `insert_task` too, whose id is still in a link of a deleted task is refused as `has_links`.
- `remove_blocker(id, blocker) -> bool`: the task no longer waits for that one. False if it did not. The task itself does not change.
- Every operation that changes a task, except `renew_lease`, sets `updated_at` to its `now`. The store never reads a clock.
- `get_task(id) -> Option<Task>`; `list_tasks(state) -> Vec<Task>`: in id order, all of them or those in one state. The list has no briefs. Both report an open task with a blocker that is not `done` as `waiting`, so a list of `open` leaves it out, and both give the id and the state of each blocker in `blocked_by` (ADR 0067).
- `snapshot() -> Snapshot`: every task, note, limit, link and record of an ended task with every column, briefs included, read in one transaction. A database with another schema number is `Error::Unsupported` ([ADR 0063](adr/0063-backup-file.md)).
- `restore(&Snapshot, now)`: puts a board in an empty database, all or nothing; a database with rows is `Refused` with the code `not_empty` and does not change. A limit below 0 is `invalid`, as in `set_repo_limit`, and so is a task that is `waiting` or has a `blocked_by`: links go in `links`. The version of a task that is not `done` becomes `now` in milliseconds, or one more than it was if that is higher; every other field is stored as it is.
- `claim_task_leased(id, owner, expected_version, now, ttl) -> bool`: `UPDATE tasks SET owner=?, state='claimed', version=version+1, lease_until=? WHERE id=? AND version=? AND state='open'`, where `lease_until` is `now + ttl`; one row updated means the claim won, so of two claimers with the same version only one gets `true`. Only an open task can be claimed (ADR 0052). There is no other way to claim, so every claim ends (ADR 0056). The statement also asks for three more things, here and in `reclaim_expired`. If the rest is right, the first of them that is missing gives a refusal: `not_for_you` if the task is for someone other than `owner` ([ADR 0065](adr/0065-a-task-for-someone-is-kept-for-them.md)), `waiting` if a blocker of the task is not `done` (ADR 0067), and `repo_full` if the task's repo has no place left (ADR 0066).
- `renew_lease(id, owner, version, now, ttl) -> bool`: moves the end of the owner's live lease (`now < lease_until`) to `now + ttl`. `version` must be the claim's version, which stays the same.
- `reclaim_expired(id, owner, version, now, ttl) -> bool`: gives a task whose lease has ended (`now >= lease_until`) to `owner` with a new lease. `version` must be the ended claim's version, which rises by one.
- In these three a `ttl` over `MAX_LEASE_SECS` (28800, 8 hours) is `Error::Config` and nothing changes. `DEFAULT_LEASE_SECS` (900) is the length for a caller that names none.
- `finish_task(id, owner, version, now, outcome) -> bool`: ends a live claim as `done` or `failed`. `done` is final; a `failed` task can be reopened.
- `release_task(id, owner, version, now) -> bool`: the task is `open` and unowned again, and its version rises.
- `assign_task(id, assignee, expected_version, now) -> bool`: makes the task one for `assignee`, or for anyone. It works on an open task and on a claim whose lease has ended, which it gives back. The version always rises, so a claim at the version from before is refused.
- `cancel_task(id, expected_version, now) -> bool`: ends a task that nobody will work on as `cancelled`, with no owner and no lease. It works on an open task, whatever its links, limit or assignee, and on a claim whose lease has ended. The version rises by one. Links and notes stay, and a task that waits for it goes on waiting (ADR 0068).
- `reopen_task(id, expected_version, now) -> bool`: makes a `failed` or `cancelled` task `open` again with no owner. The version rises by one; title, brief, repo, assignee, links and notes stay. How the task had ended goes to `task_ends` in the same transaction (ADR 0068).
- `set_repo_limit(repo, limit: Option)`: how many tasks of `repo` may be claimed at once. 0 pauses the repo and `None` takes the limit away. No claim ends by it. `list_repos(now) -> Vec<Repo>`: every repo with a limit or a task that is not `done`, `failed` or `cancelled`, with its limit and its live claims (ADR 0066).
- `insert_note_fenced(note, task_id, owner, version, now) -> bool`: writes the note, with its task, only while the claim at that version is live ([ADR 0044](adr/0044-fenced-notes.md)).
- `insert_note_on_task(note, task_id, now)`: writes the note, with its task, whatever the task's state and whoever holds it. Without such a task it is refused as `no_such_task`. A repeated id is a no-op, as in `insert_note`.
- `list_notes(task_id) -> Vec<Note>`: the notes that belong to the task, by `ts`, then `id`; none for a task that does not exist.

`connect(config)` picks the backend from the URL: `turso://path` or `sqlite://path` (Turso), `turso://path?mvcc` (Turso with MVCC), `postgres://...` (Postgres).

## Contract tests
Every backend passes the same tests.
1. `migrate` twice is harmless, keeps the rows of an older database, and refuses a newer one without changing it.
2. Inserting the same note twice leaves one note.
3. `get_note` returns what was inserted, `None` for an unknown id; `count_notes` matches.
4. `search_notes` finds a keyword in `body`, ignoring ASCII case on every backend, oldest first, and treats `%`, `_` and `\` literally; `search_notes_pattern` applies `LIKE` wildcards and `\` escapes to the whole body.
5. A new task is `open`, owner NULL, version 0; the first claim with version 0 returns true and sets owner, state `claimed`, version 1; a second claim with version 0 returns false, and so does one at the current version until the task is released.
6. Concurrent claims of one task: exactly one true. A renewal and takeovers at the end of a lease: exactly one true.
7. Data survives closing and reopening.
8. Leases: a claim expires at exactly `lease_until`; only the owner renews, and only while the lease is live; reclaim works only after expiry.
9. Finish, release and fenced notes are refused for another owner, an older version or an expired lease.
10. Errors: `Busy { attempts }` when retries run out, or when a claim, a takeover or a creation with blockers waited 5 seconds for a lock on Postgres (nothing was written), `Refused { code, message }` for a refusal with a code word, where asking again at once will not help and the text says what has to change, `Backend(msg)` for other backend failures (some of them lasting too); new variants may be added. Text with U+0000 that would be stored, and a new id over 1024 bytes, are refused as `invalid` and write nothing ([ADR 0060](adr/0060-refusal-codes-and-portable-text.md)).
11. An abandoned claim can be taken over from the second it ends. A lease over 8 hours is refused and changes nothing. A stored claim with no lease is left as it is, and only its owner can free it.
12. A new task has the time given in `created_at` and `updated_at`. Every change of state or holder sets `updated_at`; a renewal, a refused call and a note do not. A note keeps the time it first arrived and, if written under a claim, its task.
13. A snapshot has every row and every column of the board, all from one moment while others write.
14. A restored board has every field of the snapshot except the raised versions, also from one database to the other. No claim from before the restore counts; after a second restore of the same snapshot this needs a `now` that is later than the last one and past the versions. A database with rows is refused, and a restore that fails keeps nothing.
15. A task made by `create_task` keeps every field. Repeating the call changes nothing, whatever happened to the task since, and a call with another title, brief, repo or `created_by` is `already_exists`. Of several callers at once, exactly one makes the task. A brief of 32,768 bytes and names of 200 bytes are stored; one byte more, an empty one, or a name with a space, a control character or nothing beside a `/` is `invalid`. `new_repo` agrees with the list of repos before the call, whatever tasks, ends and limits came before.
16. A note can be put on a task in any state, and the task does not change. On a task that does not exist it is `no_such_task` and nothing is written. A repeated id changes nothing. `list_notes` gives the notes of one task and no others, by `ts`, then `id`, so whoever takes a task over finds what the last holder wrote. When notes and their task arrive at the same moment, a note is there exactly if its writer was told so.
17. A task that has an assignee goes only to that name and the names below it, in a claim and in a takeover; anyone else is `not_for_you` and nothing changes. `assign_task` works on an open task and from the second a lease ends, raises the version by one and fences the old holder; a wrong version, a live claim, a claim with no lease, a finished task and a task that is not there give false. Of assignments, claims, takeovers and a renewal at one moment, exactly one wins. After a `kill -9` an assignment is there as a whole or not at all, and an acknowledged one is there.
18. A repo with a limit never has more live claims than that, whatever claims, takeovers, renewals and releases arrive at one moment, also for tasks that are made at that moment, and also from two stores on one Postgres database. The two exceptions, a renewal that comes too late and a repo that gets its limit while others claim, are in ADR 0066. A place is free from the second a lease ends. Without a place, a claim or takeover that would have won is `repo_full` and nothing changes; a wrong version or state is still false, and `not_for_you` comes first. A limit of 0 pauses the repo. A lower limit ends no claim, and a renewal is never refused because of one. An upgrade to the table that is cut off by `kill -9` keeps every row, and the next one completes it.
19. An open task is reported as `waiting` as long as one of its blockers is open, waiting, claimed, failed, cancelled or not there, and as `open` once all are done, by `get_task` and by every filter of `list_tasks`. A task in any other state keeps its word. The task itself does not change when its last blocker is done. A restored board waits for the same tasks, also from one database to the other.
20. A task is there with all the blockers it was made with or not at all: with one unknown blocker among three, after a `kill -9`, and when several callers make it at one moment. A repeated call changes nothing, also after a link was taken away. 100 blockers are stored; 101, one that is named twice and the task itself are `invalid`. No order of calls, at one moment or one after the other, makes tasks wait for each other. An id that is left in a link is `has_links` until the link is removed. `remove_blocker` takes away one link and changes no task.
21. A task with a blocker that is open, waiting, claimed, failed, cancelled or not there cannot be claimed or taken over: it is `waiting`, the text names up to five of these blockers, and nothing changes. A wrong version or state is still false and `not_for_you` comes first; `repo_full` comes after it. Once all blockers are done, or the links to the others are taken away, it can be claimed. If a blocker is done or its link is taken away while others ask for the task, one of them gets it, then or at the next try; if the blocker fails, none does. Workers that ask for every task of a chain and of a diamond, ready or not, begin none too early, and neither does one that is killed with `kill -9`. Whoever holds such a task can renew, finish and release it.
22. `cancel_task` works on an open task, also one that is waiting, for someone or in a paused repo, and from the second a lease ends. A live claim, a claim with no lease, a wrong version and a task that is done, failed, cancelled or not there give false and nothing changes. Nothing that needs a claim or an open task works on a cancelled one, so the old holder cannot finish or write a fenced note. Its links stay. Of a cancellation, the holder's last calls, takeovers, assignments and claims at one moment, no two that exclude each other both succeed. After a `kill -9` a cancellation is there as a whole or not at all, and an acknowledged one is there.
23. `reopen_task` works on a failed or cancelled task only; on any other, and with a wrong version, it gives false and nothing changes. The old holder can then neither renew, finish, release nor write a fenced note, and links and notes are as they were. Of two reopens at one version one wins. A reopen and its record are there together or not at all, also after a `kill -9`.

## Turso backend
Plain WAL by default. MVCC is opt-in, chosen when the database is created, never switched later. Retry only on `Busy` and `BusySnapshot`, bounded with backoff. Scheduled TRUNCATE checkpoint, with a test that the WAL stays small. No timeout around a write. See ADR 0002. A read that grows with the board runs on a thread of the store's own, so one such read holds up no other request. Only so many run at once: when many searches and backups run, further ones wait, and lists and counts wait only for other lists and counts ([ADR 0089](adr/0089-long-reads-on-their-own-threads.md)).

## Postgres backend
`sqlx` with a connection pool. Statements use `?` and are rewritten to `$n` (`numbered_placeholders`). `claim_task_leased` is the single conditional `UPDATE` above, which is atomic in Postgres. It and `reclaim_expired` run in a short transaction that first locks the limit of the task's repo, if it has one, so that claims in that repo count each other. Postgres ends one that stands still for 3 seconds, and one that waits 5 seconds for a lock is `Busy`, so no claim holds up a server's writes for long (ADR 0066). A creation with blockers runs in a transaction with the same two limits, so it can be `Busy` too (ADR 0067). The pool waits at most 5 seconds for a connection. After `hold()`, which the server calls at start, one connection keeps an advisory lock and does every write, so a second server on the same tables is refused ([ADR 0058](adr/0058-one-server-per-postgres-database.md)). Each time the lock is taken, a database with a newer schema number is refused ([ADR 0059](adr/0059-schema-number.md)). A search, a list of tasks or notes and a backup take their rows as they come and let other requests go first after every 128, so one such read holds up no other request ([ADR 0089](adr/0089-long-reads-on-their-own-threads.md)). Tested against a temporary localhost-only Postgres with dummy data, removed afterwards; CI runs Postgres 18.7 and 19.0.

## Server (minimal)
Operations: the Store trait's operations, except `migrate`, `snapshot` and `restore`, as one JSON object per line over TCP; [USAGE.md](USAGE.md) lists them. `create_task`, `insert_note_on_task`, `list_notes`, `assign_task`, `remove_blocker`, `cancel_task`, `reopen_task`, `set_repo_limit` and `list_repos` refuse a request with a field they do not know; the other operations ignore such a field ([ADR 0076](adr/0076-create-task-refuses-unknown-fields.md)). `assign_task` also refuses one without `assignee`, which is null for anyone ([ADR 0065](adr/0065-a-task-for-someone-is-kept-for-them.md)). In the same way `set_repo_limit` needs `limit`, which is null for none; `harbormaster set-repo-limit` and `harbormaster list-repos` send these two requests for a person ([ADR 0066](adr/0066-a-repo-can-limit-its-claims.md)). If a new task's `new_repo` is true, the reply has a `hint` that names the other repos. In `create_task` a `blocked_by` that is missing or null is none; `get_task` and `list_tasks` give `blocked_by` for every task, an empty list if it waits for none ([ADR 0067](adr/0067-a-task-can-wait-for-other-tasks.md)). A claim or takeover of a task that has a brief is refused as `brief_not_shown`, unless the request says `shows_brief` ([ADR 0078](adr/0078-a-brief-goes-only-to-a-client-that-shows-it.md)). `backup` answers with a whole backup file, the only reply of more than one line; `harbormaster backup` writes it to disk and `harbormaster restore` puts it in an empty database (ADR 0063). The server sets the time used for leases, tasks and `received_at`. On the wire `claim_task` takes an optional `ttl`, 900 seconds when left out, and `claim_task_leased` is a second name for it (ADR 0056). It listens on loopback, or on a private address with a peer allowlist ([ADR 0042](adr/0042-mesh-bind-and-allowlist.md)). On SIGINT or SIGTERM it finishes the writes in progress, checkpoints and exits 0 ([ADR 0046](adr/0046-graceful-shutdown.md)). Request lines are capped at 1 MiB (ADR 0013). A non-empty line that is not JSON gets one error reply, then the server closes the connection; JSON that is not a valid request, an empty line and a line over the cap get an error and the connection stays open (ADR 0053). The server runs the scheduled checkpoint on a Turso database, every 60 seconds or `HARBORMASTER_CHECKPOINT_SECS`. The wire format and any C binding are decided in ADRs; OPEN: GP raised a C ABI so other languages can talk to Postgres and Turso quickly. Not in 0.2.0 unless GP says so.

## Dashboard (being built)
`harbormaster-dashboard <server ip:port> <listen ip:port>`, addresses only. `/` shows every task, but only 50 of the done ones, in sections, with a badge for a claim that ended or has no end and for a task that is passed around; `/finished` shows all failed and done tasks ([ADR 0079](adr/0079-dashboard-page.md)). Not shown yet: questions to a person, last notes, and when a task last changed. How often a task was changed is not known if it was not `done` in a restore (ADR 0063). The page loads again every 30 seconds. All viewers share one copy of the tasks, read again when somebody asks and it is at least 5 seconds old; a read may take 10 seconds and bring 16 MiB. While the server is away, the last copy stays under a line that says so ([ADR 0072](adr/0072-dashboard-shared-copy.md)). The program listens on loopback only and answers `GET` and `HEAD` for `/`, `/finished` and `/style.css`, one reply per connection, with no JavaScript. It never changes the board. Limits: a request head of at most 8 KiB within 5 seconds, 32 connections at once (more wait), and a reply ends after 10 seconds in which the reader took nothing or 5 minutes in all ([ADR 0070](adr/0070-dashboard-listener.md)). How to run it: [DASHBOARD.md](DASHBOARD.md).

## Later
The planned milestones, by crate, are in [roadmap.md](roadmap.md). Open: a C ABI and bindings (above), authentication ([ADR 0016](adr/0016-authentication-proposal.md), proposed). Claim leases ([ADR 0019](adr/0019-claim-leases.md)), the MCP server ([ADR 0022](adr/0022-mcp-server.md)) and the Claude Code skill ([ADR 0023](adr/0023-claude-code-skill.md)) are built.

## Quality bar
fmt, clippy `-D warnings`, tests written first, CI green, signed commits, GP co-author on every commit, gpullela reviewer on every PR, advisor review before a release.

## Versioning
The first release was `0.1.0-alpha.1` ([ADR 0028](adr/0028-first-release-0-1-0-alpha-1.md)); the current one is `0.2.0-alpha.2` ([release notes](release-0.2.0-alpha.2.md)). Next are `0.2.0-alpha.3` and `0.3.0`; `1.0.0-alpha` comes when the formats are ready to be locked ([ADR 0054](adr/0054-release-order.md)).

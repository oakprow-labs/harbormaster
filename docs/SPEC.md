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
| `version` | integer, not null | which changes to the tables this database has; now 7 |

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

Failure memory, since schema number 7 ([ADR 0164](adr/0164-failure-memory.md)). Every column but `parent` and `test` is not null.

`failures`, one row for each thing that broke; never changed or deleted:
| Column | Type | Meaning |
|---|---|---|
| `id` | TEXT primary key | chosen by the writer; `task-failure-...` for a record that the store makes itself |
| `task` | TEXT | the `id` of the task that was worked on |
| `claim_version` | integer | the version of the claim |
| `kind` | TEXT | a word for what kind of failure it is; the store itself writes `failed` and `lapsed` |
| `author` | TEXT | who recorded it; the owner of the claim in a record that the store makes itself |
| `ts` | integer | unix seconds, as given by the caller of the store; the server gives its own time ([ADR 0191](adr/0191-report-and-read-failures-over-the-wire.md)) |
| `start_commit` | TEXT | the commit the run started from; empty if not known |
| `fingerprint` | TEXT | tells the same failure apart from others; empty if there is none |
| `summary` | TEXT | what broke |
| `files` | TEXT | a JSON array of `{name, hash, size}`; the files themselves stay outside |
| `parent` | TEXT, nullable | the failure this one follows from |

`failure_events`, what happened to a failure later; only added:
| Column | Type | Meaning |
|---|---|---|
| `id` | TEXT primary key | chosen by the writer |
| `failure` | TEXT | the `id` of the failure |
| `ts` | integer | as in `failures` |
| `what` | TEXT | `replayed`, `rerun`, `solved`, `proof` or `parked` |
| `author` | TEXT | who did it |
| `result` | TEXT | what came of it; may be empty |

`lessons`, what was learned from a failure:
| Column | Type | Meaning |
|---|---|---|
| `id` | TEXT primary key | chosen by the writer |
| `failure` | TEXT | the `id` of the failure |
| `repo` | TEXT | where the lesson applies |
| `paths` | TEXT | a JSON array of the paths it applies to |
| `text` | TEXT | the lesson |
| `state` | TEXT | `new`, `active` or `parked` |
| `times_shown` | integer | how often it was shown |
| `times_failed_after` | integer | how often work failed although it was shown |
| `test` | TEXT, nullable | the name of the test that the lesson promises |

Limits, in bytes: ids, `task`, file names, paths and `test` 1,024; `summary` and `result` 1,024; `kind`, `author`, `repo`, `start_commit`, `fingerprint` and file hashes 200. `kind`, `repo`, `start_commit` and `fingerprint` have no spaces, no control characters and text on both sides of a `/`. `task` and `author` take what a task id and a claim owner may be, also nothing; `text` 1,000 and 5 lines. A failure names up to 32 files and a lesson up to 32 paths. Other text is not only white space and has no control character or line end but line feed and tab. A failure for a task that does not exist is refused as `no_such_task`; a restore takes it.

The store itself records two kinds of failure, in the transaction that changes the task: `failed` when a claim is finished as failed, and `lapsed` when a claim that ran out is taken over, assigned or cancelled ([ADR 0190](adr/0190-the-server-writes-failure-records.md)). `author` is then the first 200 bytes of the claim's owner and `ts` the operation's `now`. A task with an id over 1,024 bytes, from before that limit, gets no record.

Records of a task that was removed stay, and so do records that point at a failure that was removed by hand.

Beside the primary keys there are three indexes: `tasks_unfinished`, `tasks (repo)` where `state` is not `done`, `failed` or `cancelled` ([ADR 0151](adr/0151-index-the-unfinished-tasks-by-repo.md)), `failure_events_failure`, `failure_events (failure)`, and `notes_last_by_task`, `notes (task, ts DESC, id DESC)` where `task` is not null, on Postgres with the first 256 characters of `task` and `id` ([ADR 0199](adr/0199-the-last-note-of-each-task.md)). `migrate` makes each if it is missing, also in a database that has the schema number already; one whose table is missing is not made. Note search scans `body`, with `LIKE`, or with `instr` for a keyword on Turso (see ADR 0011).

## Store trait
Async. SQL is written once with `?` and rewritten to `$n` for Postgres.
- `migrate()`: create the tables if missing, upgrade an older database and write its schema number; make the indexes that are missing. A database with a higher number than this version knows is `Error::Unsupported` and nothing changes (ADR 0059).
- `insert_note(&Note, now)`: `ON CONFLICT (id) DO NOTHING`, so a repeat insert is a no-op and `received_at` stays the first `now`.
- `get_note(id) -> Option<Note>`; `count_notes() -> i64`.
- `search_notes(keyword) -> Vec<Note>`: the keyword is plain text, matched anywhere in `body`, ignoring case (Turso: ASCII letters only; Postgres: the database's locale; ADR 0050); `%`, `_` and `\` are ordinary characters.
- `search_notes_pattern(pattern) -> Vec<Note>`: a SQL `LIKE` pattern for the whole body, ignoring case as `search_notes` does; `%` any run, `_` one character, `\` escapes. A separate, explicit operation, never the default (ADR 0011). On Turso a pattern reads an old note whose `body` holds U+0000 only up to that character; `search_notes` reads all of it ([ADR 0060](adr/0060-refusal-codes-and-portable-text.md)).
- `insert_task(id, title, now)`: starts as `open`, owner NULL, version 0; a repeated id is an error.
- `create_task(&NewTask, now) -> Created { created, new_repo }`: the same, with `created_by` and an optional `brief`, `repo`, `assignee` and `blocked_by`. If the id has a task with the same title, brief, repo and `created_by`, `created` is false and nothing changes; if one of them differs, it is refused as `already_exists` ([ADR 0071](adr/0071-create-a-task-with-its-brief.md)). `new_repo` is true if the task was made in a repo that `list_repos` did not give before, while it gave others: the name may be misspelled (ADR 0066). `blocked_by` names up to 100 tasks that must be `done` first. The task and its links are written in one transaction; if a blocker does not exist it is `no_such_task` and nothing is written ([ADR 0067](adr/0067-a-task-can-wait-for-other-tasks.md)).
- A new task, by `insert_task` too, whose id is still in a link of a deleted task is refused as `has_links`.
- `remove_blocker(id, blocker) -> bool`: the task no longer waits for that one. False if it did not. The task itself does not change.
- Every operation that changes a task, except `renew_lease`, sets `updated_at` to its `now`. The store never reads a clock.
- `get_task(id) -> Option<Task>`; `list_tasks(state) -> Vec<Task>`: in id order, all of them or those in one state. The list has no briefs. Both report an open task with a blocker that is not `done` as `waiting`, so a list of `open` leaves it out, and both give the id and the state of each blocker in `blocked_by` (ADR 0067).
- `snapshot() -> Snapshot`: every task, note, limit, link, record of an ended task, failure, event and lesson with every column, briefs included, read in one transaction. A database with another schema number is `Error::Unsupported` ([ADR 0063](adr/0063-backup-file.md)). `snapshot_rows(take)` gives the same board to a function row by row ([ADR 0197](adr/0197-a-backup-and-a-restore-go-row-by-row.md)).
- `restore(&Snapshot, now)`: puts a board in an empty database, all or nothing; a database with rows is `Refused` with the code `not_empty` and does not change. A limit below 0 is `invalid`, as in `set_repo_limit`, and so is a task that is `waiting` or has a `blocked_by`: links go in `links`. The version of a task that is not `done` becomes `now` in milliseconds, or one more than it was if that is higher; every other field is stored as it is. `restore_rows(rows, now)` does the same with rows that it reads one at a time, three times over; rows in another order than that of a board are `invalid` (ADR 0197).
- `claim_task_leased(id, owner, expected_version, now, ttl) -> bool`: `UPDATE tasks SET owner=?, state='claimed', version=version+1, lease_until=? WHERE id=? AND version=? AND state='open'`, where `lease_until` is `now + ttl`; one row updated means the claim won, so of two claimers with the same version only one gets `true`. Only an open task can be claimed (ADR 0052). There is no other way to claim, so every claim ends (ADR 0056). The statement also asks for three more things, here and in `reclaim_expired`. If the rest is right, the first of them that is missing gives a refusal: `not_for_you` if the task is for someone other than `owner` ([ADR 0065](adr/0065-a-task-for-someone-is-kept-for-them.md)), `waiting` if a blocker of the task is not `done` (ADR 0067), and `repo_full` if the task's repo has no place left (ADR 0066).
- `renew_lease(id, owner, version, now, ttl) -> bool`: moves the end of the owner's live lease (`now < lease_until`) to `now + ttl`. `version` must be the claim's version, which stays the same.
- `reclaim_expired(id, owner, version, now, ttl) -> bool`: gives a task whose lease has ended (`now >= lease_until`) to `owner` with a new lease. `version` must be the ended claim's version, which rises by one. The ended claim is recorded as a `lapsed` failure (ADR 0190).
- In these three a `ttl` over `MAX_LEASE_SECS` (28800, 8 hours) is `Error::Config` and nothing changes. `DEFAULT_LEASE_SECS` (900) is the length for a caller that names none.
- `finish_task(id, owner, version, now, outcome) -> bool`: ends a live claim as `done` or `failed`. `done` is final; a `failed` task can be reopened, and its claim is recorded as a `failed` failure (ADR 0190).
- `release_task(id, owner, version, now) -> bool`: the task is `open` and unowned again, and its version rises.
- `assign_task(id, assignee, expected_version, now) -> bool`: makes the task one for `assignee`, or for anyone. It works on an open task and on a claim whose lease has ended, which it gives back and records as a `lapsed` failure (ADR 0190). The version always rises, so a claim at the version from before is refused.
- `cancel_task(id, expected_version, now) -> bool`: ends a task that nobody will work on as `cancelled`, with no owner and no lease. It works on an open task, whatever its links, limit or assignee, and on a claim whose lease has ended, which it records as a `lapsed` failure (ADR 0190). The version rises by one. Links and notes stay, and a task that waits for it goes on waiting (ADR 0068).
- `reopen_task(id, expected_version, now) -> bool`: makes a `failed` or `cancelled` task `open` again with no owner. The version rises by one; title, brief, repo, assignee, links and notes stay. How the task had ended goes to `task_ends` in the same transaction (ADR 0068).
- `set_repo_limit(repo, limit: Option)`: how many tasks of `repo` may be claimed at once. 0 pauses the repo and `None` takes the limit away. No claim ends by it. `list_repos(now) -> Vec<Repo>`: every repo with a limit or a task that is not `done`, `failed` or `cancelled`, with its limit and its live claims (ADR 0066).
- `insert_note_fenced(note, task_id, owner, version, now) -> bool`: writes the note, with its task, only while the claim at that version is live ([ADR 0044](adr/0044-fenced-notes.md)).
- `insert_note_on_task(note, task_id, now)`: writes the note, with its task, whatever the task's state and whoever holds it. Without such a task it is refused as `no_such_task`. A repeated id is a no-op, as in `insert_note`.
- `list_notes(task_id) -> Vec<Note>`: the notes that belong to the task, by `ts`, then `id`; none for a task that does not exist.
- `list_recent_notes(&NoteFilter) -> Vec<NoteSummary>`: the newest notes first, by `ts`, then by id in byte order, optionally only those of one `author` and one `kind`, exactly. At most `limit`: 20 when left out, from 0 to 200, otherwise `invalid`. Each has the first 200 characters of its body, author and kind, and the body's length in bytes, not the whole body ([ADR 0163](adr/0163-list-the-newest-notes-without-their-bodies.md)).
- `list_last_notes() -> Vec<NoteSummary>`: the last note of each task that has one, newest first by `ts`, then id in byte order, with the same fields as `list_recent_notes`. A note without a task is not included. It has no limit: like `list_tasks`, it grows with the tasks, and not with the notes of each ([ADR 0199](adr/0199-the-last-note-of-each-task.md)).
- `insert_failure(&Failure)`, `insert_failure_event(&FailureEvent)`, `insert_lesson(&Lesson)`: sending the same record again changes nothing; for a lesson the state and counts do not count. Another record with the id is `already_exists`. An event or lesson of a failure that is not there, or a failure whose `parent` is not there, is `no_such_failure`. A value over a limit, an empty required one, or a failure that is its own `parent` is `invalid`. A restore takes records of a failure that is not there.
- `list_recent_failures(&FailureFilter) -> Vec<Failure>`: the newest failures first, by `ts`, then by id in byte order, optionally only those of one `task`. `limit` is as in `list_recent_notes` (ADR 0191).
- `get_failure(id)`, `list_failures()`, `get_lesson(id)`, `list_lessons()`: lists are in id order. `list_failure_events(failure)`: by `ts`, then `what`, `author`, `result` and `id`.
- `get_failure_event(id)`; `list_lessons_for(&LessonFilter) -> Vec<Lesson>`: the lessons of one `repo` in id order, optionally only those that name one of `paths` or none at all, and only those after the id `after`. `limit` is as in `list_recent_notes` ([ADR 0193](adr/0193-send-failure-events-and-lessons.md)).
- `count_lesson_shown(id) -> bool`, `count_lesson_failed_after(id) -> bool`: add one to the count, up to the largest integer; false if there is no such lesson. A repeated call counts again. No call changes a lesson's state yet.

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
10. Errors: `Busy { attempts }` when retries run out, or when a claim, a takeover, a failed finish, an assignment, a cancellation, a reopen or a creation with blockers waited 5 seconds for a lock on Postgres (nothing was written), `Refused { code, message }` for a refusal with a code word, where asking again at once will not help and the text says what has to change, `Backend(msg)` for other backend failures (some of them lasting too); new variants may be added. Text with U+0000 that would be stored, and a new id over 1024 bytes, are refused as `invalid` and write nothing ([ADR 0060](adr/0060-refusal-codes-and-portable-text.md)).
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
24. `list_recent_notes` gives the newest notes first, those of one second in the byte order of their ids, and filters by `author` and `kind`. The limit is 20 when left out, and 0 to 200. A body, an author and a kind are cut after 200 characters; the body's length is in bytes. U+0000 in a filter is `invalid`.
25. A failure, event or lesson keeps every field through a snapshot and a restore, also from one database to the other. Sent again it is stored once. Each limit is stored at its size and refused one byte over, by the insert and by the restore. An upgrade from schema number 6 keeps every row.
26. A failed finish, and a takeover, an assignment or a cancellation of a claim that ran out, each leave one failure with the claim's version and owner. If the failure cannot be stored the task does not change, and after a `kill -9` a failed finish and its failure are both there or both not. A finish as `done`, a release, a call on an open task, a repeated call and a refused one leave none. Of two such calls at one moment one wins, and only it is recorded. No owner's name and no task id keeps a task from being failed or freed.
27. The newest failures come first, at most 200 and only those of one task if asked. A failure that is sent to the server again is stored once, with its first time, and no client can use an id of the server's own records.
28. The lessons of a repo come in id order, at most 200 at once, and page by page none is missed. A path keeps those that name it and those that name none. An event that is sent to the server again keeps its first time, and a lesson its state and counts.
29. A lesson is shown only while the file of approved lessons has it on a whole line, the same in every field that its writer chose, and at most 3 of a repo at once, in the order of the file. A file that cannot be used, or none, shows nothing.
30. `list_last_notes` gives one note for each task that has one: the one with the latest `ts`, and of those the one with the highest id in byte order. The newest is first. A note without a task is not in it. A caller that asks again while notes are written never gets an older one than before.

## Turso backend
Plain WAL by default. MVCC is opt-in, chosen when the database is created, never switched later. Retry only on `Busy` and `BusySnapshot`, bounded with backoff. Scheduled TRUNCATE checkpoint, with a test that the WAL stays small. No timeout around a write. See ADR 0002. A read that grows with the board runs on a thread of the store's own, so one such read holds up no other request. Only so many run at once: when many searches and backups run, further ones wait, and lists and counts wait only for other lists and counts; the lists of the newest and of the last notes count as searches here ([ADR 0089](adr/0089-long-reads-on-their-own-threads.md)).

## Postgres backend
`sqlx` with a connection pool. Statements use `?` and are rewritten to `$n` (`numbered_placeholders`). `claim_task_leased` is the single conditional `UPDATE` above, which is atomic in Postgres. It and `reclaim_expired` run in a short transaction that first locks the limit of the task's repo, if it has one, so that claims in that repo count each other. Postgres ends one that stands still for 3 seconds, and one that waits 5 seconds for a lock is `Busy`, so no claim holds up a server's writes for long (ADR 0066). A creation with blockers runs in a transaction with the same two limits, so it can be `Busy` too (ADR 0067). So do a failed finish, an assignment, a cancellation and a reopen. The pool waits at most 5 seconds for a connection. After `hold()`, which the server calls at start, one connection keeps an advisory lock and does every write, so a second server on the same tables is refused ([ADR 0058](adr/0058-one-server-per-postgres-database.md)). Each time the lock is taken, a database with a newer schema number is refused ([ADR 0059](adr/0059-schema-number.md)). A search, a list of tasks or notes and a backup take their rows as they come and let other requests go first after every 128, so one such read holds up no other request ([ADR 0089](adr/0089-long-reads-on-their-own-threads.md)). Tested against a temporary localhost-only Postgres with dummy data, removed afterwards; CI runs Postgres 18.7 and 19.0.

## Server (minimal)
Operations: the Store trait's operations as one JSON object per line over TCP, except `migrate`, `snapshot`, `restore` and their two forms by row, `get_failure_event`, `list_failure_events` and the two counts of a lesson. `report_failure` and `add_failure_event` are the inserts with the server's time, `propose_lesson` is the insert of a new lesson, and `list_failures` and `list_lessons` are `list_recent_failures` and `list_lessons_for` (ADR 0191, ADR 0193). `show_lessons` gives the first 3 lessons of a repo that a person has approved, and counts each as shown: they are in the file named by `HARBORMASTER_LESSONS`, one per line, with every field that their writer chose. A parked lesson is not shown ([ADR 0194](adr/0194-lessons-at-claim-need-a-line-in-a-file.md)); [USAGE.md](USAGE.md) lists them. `create_task`, `insert_note_on_task`, `list_notes`, `list_recent_notes`, `list_last_notes`, `assign_task`, `remove_blocker`, `cancel_task`, `reopen_task`, `set_repo_limit`, `list_repos`, `report_failure`, `list_failures`, `get_failure`, `add_failure_event`, `propose_lesson`, `list_lessons`, `get_lesson` and `show_lessons` refuse a request with a field they do not know; the other operations ignore such a field ([ADR 0076](adr/0076-create-task-refuses-unknown-fields.md)). `assign_task` also refuses one without `assignee`, which is null for anyone ([ADR 0065](adr/0065-a-task-for-someone-is-kept-for-them.md)). In the same way `set_repo_limit` needs `limit`, which is null for none; `harbormaster set-repo-limit` and `harbormaster list-repos` send these two requests for a person ([ADR 0066](adr/0066-a-repo-can-limit-its-claims.md)). `harbormaster import-plan` makes tasks from a plan file for a person; it never removes a link and leaves the tasks of others alone ([ADR 0162](adr/0162-the-import-reports-and-never-removes-a-link.md)). `harbormaster reject-result` records a failure of the kind `rejected` for a task with `report_failure`, for a person ([ADR 0195](adr/0195-reject-a-result-from-the-command-line.md)). If a new task's `new_repo` is true, the reply has a `hint` that names the other repos. In `create_task` a `blocked_by` that is missing or null is none; `get_task` and `list_tasks` give `blocked_by` for every task, an empty list if it waits for none ([ADR 0067](adr/0067-a-task-can-wait-for-other-tasks.md)). A claim or takeover of a task that has a brief is refused as `brief_not_shown`, unless the request says `shows_brief` ([ADR 0078](adr/0078-a-brief-goes-only-to-a-client-that-shows-it.md)). `backup` answers with a whole backup file, the only reply of more than one line; `harbormaster backup` writes it to disk and `harbormaster restore` puts it in an empty database (ADR 0063). The server sets the time used for leases, tasks and `received_at`. On the wire `claim_task` takes an optional `ttl`, 900 seconds when left out, and `claim_task_leased` is a second name for it (ADR 0056). It listens on loopback, or on a private address with a peer allowlist ([ADR 0042](adr/0042-mesh-bind-and-allowlist.md)). On SIGINT or SIGTERM it finishes the writes in progress, checkpoints and exits 0 ([ADR 0046](adr/0046-graceful-shutdown.md)). Request lines are capped at 1 MiB (ADR 0013). A non-empty line that is not JSON, or not UTF-8, gets one error reply, then the server closes the connection; JSON that is not a valid request, an empty line and a line over the cap get an error and the connection stays open (ADR 0053). The server runs the scheduled checkpoint on a Turso database, every 60 seconds or `HARBORMASTER_CHECKPOINT_SECS`. The wire format and any C binding are decided in ADRs; OPEN: GP raised a C ABI so other languages can talk to Postgres and Turso quickly. Not in 0.2.0 unless GP says so.

## Dashboard (being built)
`harbormaster-dashboard <server ip:port> <listen ip:port>`, addresses only. `/` shows every task, but only 50 of the done ones, in sections, with a badge for a claim that ended or has no end and for a task that is passed around; `/finished` shows all failed and done tasks ([ADR 0079](adr/0079-dashboard-page.md)). Not shown yet: questions to a person. Each row shows when a task last changed and the start of its last note, read with `list_last_notes` or, from a server without that request, taken from the newest 200 notes of the board ([ADR 0199](adr/0199-the-last-note-of-each-task.md), [ADR 0165](adr/0165-the-dashboard-takes-last-notes-from-the-newest-200.md)). How often a task was changed is not known if it was not `done` in a restore (ADR 0063). The page loads again every 30 seconds. All viewers share one copy of the tasks, read again when somebody asks and it is at least 5 seconds old; a read may take 10 seconds, and each of its two replies, the tasks and the notes, may be 16 MiB. While the server is away, the last copy stays under a line that says so ([ADR 0072](adr/0072-dashboard-shared-copy.md)). The program listens on loopback only and answers `GET` and `HEAD` for `/`, `/finished` and `/style.css`, one reply per connection, with no JavaScript. It never changes the board. Limits: a request head of at most 8 KiB within 5 seconds, 32 connections at once (more wait), and a reply ends after 10 seconds in which the reader took nothing or 5 minutes in all ([ADR 0070](adr/0070-dashboard-listener.md)). How to run it: [DASHBOARD.md](DASHBOARD.md).

## Later
The planned milestones, by crate, are in [roadmap.md](roadmap.md). Open: a C ABI and bindings (above), authentication ([ADR 0016](adr/0016-authentication-proposal.md), proposed). Claim leases ([ADR 0019](adr/0019-claim-leases.md)), the MCP server ([ADR 0022](adr/0022-mcp-server.md)) and the Claude Code skill ([ADR 0023](adr/0023-claude-code-skill.md)) are built.

## Quality bar
fmt, clippy `-D warnings`, tests written first, CI green, signed commits, GP co-author on every commit, gpullela reviewer on every PR, advisor review before a release.

## Versioning
The first release was `0.1.0-alpha.1` ([ADR 0028](adr/0028-first-release-0-1-0-alpha-1.md)); the current one is `0.2.0-alpha.2` ([release notes](release-0.2.0-alpha.2.md)). Next are `0.2.0-alpha.3` and `0.3.0`; `1.0.0-alpha` comes when the formats are ready to be locked ([ADR 0054](adr/0054-release-order.md)).

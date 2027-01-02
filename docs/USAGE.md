# Using harbormaster ourselves (draft)

This page describes `0.2.0-alpha.3` ([release notes](release-0.2.0-alpha.3.md)) and what has been added after it, which is not released yet. For a release, read the page at its tag, for example [that of `0.2.0-alpha.3`](https://github.com/oakprow-labs/harbormaster/blob/v0.2.0-alpha.3/docs/USAGE.md).

To set it up on one machine, with a service and backups, follow [ONE-MACHINE.md](ONE-MACHINE.md).

## Run the server
```
cargo run --release -p harbormaster -- turso:///var/lib/harbormaster/crew.db 127.0.0.1:7878
```
- The first argument is the database URL: `turso://path` or `sqlite://path` (plain WAL), `turso://path?mvcc` (MVCC, chosen when the file is created); its log is `<path with the extension replaced by .db-log>`, so keep one MVCC database per file stem in a directory, or `postgres://user@host/db`.
- On Windows, write the path straight after the two slashes (`turso://C:\path\crew.db`); see [WINDOWS.md](WINDOWS.md).
- The second is the address. By default it must be a loopback address. To serve other machines over a private network (a WireGuard mesh such as NetBird or Headscale), bind the machine's private address and name the peers that may connect with `HARBORMASTER_ALLOW`, a comma-separated list of private CIDR ranges (for example `HARBORMASTER_ALLOW=100.64.0.0/10`). Wildcard and public addresses are always refused, and a range that reaches public space is refused. There is no authentication yet: the network is the only gate, so use it only on a mesh whose members you trust (ADR 0042).
- What this point says of the start is not in `0.2.0-alpha.3`. Before `listening on ADDRESS` the server prints one line with its version, whether it opened a board or made a new, empty one, where that is (the path of a Turso file; the database and host of Postgres, never a password) and how many tasks and notes it holds, counted up to 100000. It takes the port before it opens the database, so a busy port leaves no new files. A new Turso database and its logs get mode 0600 on Unix, also logs that were left beside a lost or empty one. The logs get it just after they are opened, so for a moment they have the usual mode, before any task or note is in them. If a start is cut off in that moment, the next one sets the mode. A database that holds a board keeps its files' modes, and a start that is refused because another server uses the files changes no mode and no note. `--version` and `--help` print and exit, here and in `harbormaster-mcp`.
- The server creates the tables on start; a stop signal while it opens, locks or upgrades the database ends it at once with exit 0, and the next start finishes what was cut off. It checkpoints a Turso WAL every 60 seconds (`HARBORMASTER_CHECKPOINT_SECS` changes it); a failed checkpoint is printed to stderr and retried at the next interval, and nothing is lost. A request that arrives during a checkpoint waits for it, however slow the disk is: a write, and on `?mvcc` a read too. A checkpoint fails while searches, lists or backups overlap without a gap, and the log file grows until one succeeds. On `?mvcc` it can also fail while writes run without any pause. Writes alone do not make the log grow for long: Turso also checkpoints on its own when the log reaches about 4 MB.
- A new `?mvcc` database is made in files called `crew.db.unfinished.*` and gets its name when it is complete, so it can be cut off at any time. This needs a file system with hard links. If the path is a symbolic link, the database and its `.db-log` file are made where the link leads, and the `-wal` file beside the link. If the database is missing but its `-wal` or `.db-log` file still holds data, the server refuses to make a new one ([ADR 0084](adr/0084-new-mvcc-database-under-another-name.md)).
- **A version after `0.2.0-alpha.3` upgrades the database one way, to schema number 7.** [Make a backup](#back-up) before you start it. `0.2.0-alpha.2` and `0.2.0-alpha.3` refuse the upgraded database. `0.1.0-alpha.1`, `0.2.0-alpha.1` and a build from `main` with the number `0.1.0-rc.1` do not read the schema number: never start one of them on it. [RUNBOOK.md](RUNBOOK.md#6-upgrades) has the steps.
- **An older version could leave a new `?mvcc` database damaged** when its first start was cut off. The server then exits with `a program was cut off while it made this database` and names the files to delete. They hold no notes or tasks. Do not delete a database on any other error.
- Stop it with Ctrl-C or `kill` (SIGINT or SIGTERM; on Windows Ctrl+C or Ctrl+Break): it stops accepting, finishes the writes in progress, checkpoints once and exits 0. Connections still busy after 10 seconds are abandoned. A scheduled checkpoint that is still at work is waited for first. On Turso without `?mvcc` that last checkpoint also waits for a write that is still at work, up to about 40 seconds in all if it is stuck, and then fails. If a search or a backup on Turso is still at work then, the checkpoint can fail: the server says so and exits 1, and the next start reads what is left in the log files. Nothing is lost ([ADR 0089](adr/0089-long-reads-on-their-own-threads.md)).
- The server also stops by itself, with exit status 1, when it can no longer write (ADR 0032). It first sends the replies in progress, for at most 5 seconds.

## Talk to it
One JSON object per line over TCP, one JSON reply per line. A request line may be at most 1 MiB.
```
{"op":"insert_note","id":"<uuid>","ts":1766275200,"author":"oakprow","kind":"decision","body":"use plain WAL"}   -> {"ok":true}
{"op":"get_note","id":"<uuid>"}                  -> {"note":{...}} or {"note":null}
{"op":"count_notes"}                             -> {"count":1}
{"op":"search_notes","keyword":"plain WAL"}      -> {"notes":[...]}   (literal, ignores case; outside ASCII only on Postgres)
{"op":"search_notes_pattern","pattern":"%WAL%"}  -> {"notes":[...]}   (SQL LIKE wildcards)
{"op":"insert_task","id":"t1","title":"fix CI"}  -> {"ok":true}
{"op":"create_task","id":"t2","title":"fix the login test","created_by":"server/lead","brief":"Run it 50 times and find why it fails.","repo":"web","assignee":"pc"}  -> {"created":true}   (`brief`, `repo` and `assignee` are optional; false if the same task was there already; a [`hint`](#creating-a-task) can come with it)
{"op":"create_task","id":"t3","title":"release it","created_by":"server/lead","blocked_by":["t1","t2"]}  -> {"created":true}   (nobody can claim it [until both are `done`](#a-task-that-waits-for-others))
{"op":"remove_blocker","id":"t3","blocker":"t2"}  -> {"removed":true}   (t3 no longer waits for t2; false if it did not)
{"op":"get_task","id":"t1"}                      -> {"task":{"state":"open","owner":null,"version":0,...}}
{"op":"claim_task","id":"t1","owner":"oakprow","expected_version":0}  -> {"claimed":true,"lease_until":1766276100}   (an open task only; ends 900 seconds from now, or after `ttl` seconds if you send one)
{"op":"claim_task_leased","id":"t1","owner":"oakprow","expected_version":0,"ttl":300}  -> {"claimed":true,"lease_until":1766275500}   (the same request under another name; `0.1.0-alpha.1` accepts `ttl` only here)
{"op":"claim_task_leased","id":"t2","owner":"pc/alice","expected_version":0,"ttl":300,"shows_brief":true}  -> {"claimed":true,"lease_until":1766275500}   (a task that has a brief needs `shows_brief`, here and in `reclaim_expired`)
{"op":"renew_lease","id":"t1","owner":"oakprow","version":1,"ttl":300}  -> {"extended":true,"lease_until":1766275500}   (owner only, while the lease is live, at the claim's version, which stays the same)
{"op":"reclaim_expired","id":"t1","owner":"other","version":1,"ttl":300}  -> {"reclaimed":true,"lease_until":1766275800}   (only once the lease has expired, at the expired claim's version, which rises by one)
{"op":"insert_note_fenced","id":"n2","ts":5,"author":"oakprow","kind":"observation","body":"...","task":"t1","owner":"oakprow","version":1}  -> {"written":true}   (false and nothing stored once the claim expired, was taken over or released)
{"op":"insert_note_on_task","id":"n3","ts":1766275200,"author":"server/lead","kind":"decision","body":"Leave the old table alone.","task":"t1"}  -> {"ok":true}   (needs no claim; an error if there is no such task)
{"op":"list_notes","task":"t1"}  -> {"notes":[...]}   (the notes on this task, by `ts`)
{"op":"list_recent_notes"}  -> {"notes":[...]}   (the newest 20 notes, each with the start of its body)
{"op":"list_recent_notes","author":"ann","kind":"decision","limit":5}  -> {"notes":[...]}
{"op":"list_last_notes"}                         -> {"notes":[...]}   (the last note of each task that has one)
{"op":"list_tasks","state":"open"}  -> {"tasks":[...]}   (id order; leave `state` out for all)
{"op":"list_tasks","state":"claimed","with_time":true}  -> {"tasks":[...],"time":1766275600}   (the server's clock, in Unix seconds, read before the tasks; not in 0.2.0-alpha.3)
{"op":"finish_task","id":"t1","owner":"oakprow","version":1,"outcome":"done"}  -> {"finished":true}   (`done` or `failed`; the owner's live claim at that version only)
{"op":"release_task","id":"t1","owner":"oakprow","version":1}  -> {"released":true}   (the task is open again and its version rises, so the old holder is fenced out)
{"op":"assign_task","id":"t1","assignee":"box","expected_version":0}  -> {"assigned":true}   (null for anyone; an open task, or a claim that has ended, at its current version, which rises by one)
{"op":"cancel_task","id":"t1","expected_version":0}  -> {"cancelled":true}   (nobody is to do it; an open task, or a claim that has ended, at its current version, which rises by one)
{"op":"reopen_task","id":"t1","expected_version":1}  -> {"reopened":true}   (a `failed` or `cancelled` task, at its current version, which rises by one; a `done` one stays done)
{"op":"set_repo_limit","repo":"web","limit":2}  -> {"ok":true}   (at most 2 of its tasks claimed at once; 0 pauses the repo, null is no limit)
{"op":"list_repos"}  -> {"repos":[{"claimed":1,"limit":2,"repo":"web"}]}   (every repo that has a limit or a task that is not `done`, `failed` or `cancelled`; `limit` is null for none)
{"op":"report_failure","id":"f1","task":"t1","claim_version":1,"kind":"test","author":"pc/alice","summary":"the login test timed out","start_commit":"3f2a9c1","fingerprint":"login-timeout","files":[{"name":"src/login.rs","hash":"9b1c","size":812}],"parent":null}  -> {"ok":true}   ([why work failed](#failures); the last four may be left out)
{"op":"get_failure","id":"f1"}  -> {"failure":{...}}   (null if there is none)
{"op":"list_failures"}  -> {"failures":[...]}   (the newest 20)
{"op":"list_failures","task":"t1","limit":5}  -> {"failures":[...]}
{"op":"add_failure_event","id":"e1","failure":"f1","what":"solved","author":"pc/alice","result":"raised the timeout"}  -> {"ok":true}   (what happened to a failure later)
{"op":"propose_lesson","id":"l1","failure":"f1","repo":"web","paths":["src/login.rs"],"text":"The login test needs 30 seconds on a slow machine.","test":"login_waits"}  -> {"ok":true}   ([what a failure teaches](#lessons); `test` may be left out)
{"op":"list_lessons","repo":"web"}  -> {"lessons":[...]}   (the first 20 of the repo, in id order)
{"op":"list_lessons","repo":"web","paths":["src/login.rs"],"after":"l1","limit":5}  -> {"lessons":[...]}
{"op":"get_lesson","id":"l1"}  -> {"lesson":{...}}   (null if there is none)
{"op":"show_lessons","repo":"web"}  -> {"lessons":[...]}   (up to 3 that a person has [approved](#showing-a-lesson), each counted as shown)
{"op":"claim_next_task","owner":"pc/alice","repo":"web","ttl":900}  -> {"task":{...},"taken_over":false} or {"task":null}   (claims the next ready task for this owner; `repo` and `ttl` may be left out or null)
```
One request answers with many lines: `{"op":"backup"}` sends the whole board as a backup file, from its `backup` line to its `end` line. Use `harbormaster backup`, which checks what it gets, and not the client library, which reads one line per request ([ADR 0063](adr/0063-backup-file.md)). The request takes no other field and, unlike `create_task`, ignores one that you add ([ADR 0076](adr/0076-create-task-refuses-unknown-fields.md)).

A bad request gets `{"error":"..."}` and the connection stays open: an unknown `op`, a missing field, a wrong type, an empty line or a line over the limit. A line that is not JSON, or not UTF-8, gets the error and then the server closes the connection, so that, for example, an HTTP request cannot run an operation carried in its body (ADR 0053). Inserting a note with an id that exists is a no-op, so a retry is safe; the note keeps the time it first arrived. A claim wins only if the task is `open`, `expected_version` is its current version and the task is [for the `owner`](#a-task-for-someone); read the task first, then claim with its version.

### Refusals
Some errors also have a `code`, a word for programs. For those, asking again at once will not help; the text says what has to change. An error without a `code` may be lasting too (a bad request or a bad `ttl`, for example). A refusal with a code looks like this: `{"error":"`body` must not contain U+0000","code":"invalid"}`. In Rust it is `Error::Refused`; an MCP session gets only the text. Nothing was stored or changed, and the connection stays open. These are all the codes; treat one you do not know as a plain error.

| Code | Comes from | What to do |
|---|---|---|
| `invalid` | a new note, task, failure, event or lesson, a claim, a takeover, an assignment, a limit | The error names the field and what is wrong with it. Correct it and send again: the rules are below this table and in [Creating a task](#creating-a-task). In `crewlog` also from a `restore` into Postgres, if the board has text that only Turso can store; the error names the row. A `restore` into either database gives it for a repo limit below 0. |
| `already_exists` | `create_task`, `report_failure`, `add_failure_event`, `propose_lesson` | Another record of that kind has this `id`, and the error names what differs. For a new one, use a new `id`. To correct a task that is there, [put a note on it](#notes-on-a-task). |
| `brief_not_shown` | a claim, a takeover | Upgrade `harbormaster-mcp`. In a client of your own, show the brief and [say so](#claiming-a-task-that-has-a-brief). |
| `not_for_you` | a claim, a takeover | The task is [for someone else](#a-task-for-someone); the error says for whom. Pick another task. |
| `waiting` | a claim, a takeover | The task waits for others that are not `done` yet ([ADR 0067](adr/0067-a-task-can-wait-for-other-tasks.md)); the error names them with their states, at most five. Pick another task and come back later. If one of them is `failed`, `cancelled` or `missing`, that does not help: someone has to [reopen it](#cancel-and-reopen) and get it done, or [take its link away](#a-task-that-waits-for-others). |
| `repo_full` | a claim, a takeover | The task's repo has [as many claims as it may have](#a-limit-on-the-claims-of-a-repo). Take a task of another repo, or come back when enough leases have ended: the error names the next one to end. For a paused repo it names none: the repo opens again when its limit is raised or taken away. |
| `no_such_task` | `insert_note_on_task`, `report_failure`, a `create_task` with `blocked_by` | Look for the right `id` with `list_tasks`. The error shows the one you sent, an odd one in quotes and a long one cut after 100 characters. Of several blockers it is the first that is not there. |
| `no_such_failure` | `add_failure_event`, `propose_lesson`, `report_failure` with a `parent` | Look for the right `id` with `list_failures`. |
| `has_links` | `create_task`, `insert_task` | Someone deleted a task with this `id` by hand, and links to or from it are left. Use a new `id`, or [take away](#a-task-that-waits-for-others) the links that the error names, at most five at a time, and send again. |
| `not_empty` | `restore` in `crewlog`, never the server | Restore into an empty database. `harbormaster restore` shows only the text, "the database is not empty". |

Both Turso and Postgres refuse, and write nothing for, U+0000 in a note's `id`, `author`, `kind` or `body`, the `task` of `insert_note_on_task`, any text of a new task, the `assignee` of `assign_task`, the `repo` of `set_repo_limit`, or the `owner` of a claim or takeover, and a new note or task `id` over 1,024 bytes ([ADR 0060](adr/0060-refusal-codes-and-portable-text.md)). Rows already stored stay readable, and their claims can still be renewed and ended.

From a shell on the box: `printf '%s\n' '{"op":"count_notes"}' | nc 127.0.0.1 7878`.

### Creating a task
`create_task` makes an open task that carries its instructions. `insert_task` still works, but stores only an `id` and a `title`.

- `created_by` is required. `brief` (what to do, in full), `repo`, `assignee` and `blocked_by` are optional. With an `assignee` the task is kept for them (see [A task for someone](#a-task-for-someone)), and with `blocked_by` it waits (see [A task that waits for others](#a-task-that-waits-for-others)).
- Sending the same request again is safe, so do that if the connection broke before the reply. `{"created":false}` means that a task with this `id` and the same `title`, `brief`, `repo` and `created_by` was there already, and nothing changed. The assignee and the blockers are not compared. If one of the four differs, the answer is an error with the code `already_exists`.
- A brief is 1 to 32,768 bytes of UTF-8. The three names are 1 to 200 bytes, with no spaces or control characters, and with text on both sides of every `/`. Anything else is refused as `invalid`, never cut to fit ([ADR 0071](adr/0071-create-a-task-with-its-brief.md)).
- A field that `create_task` does not know, such as a misspelled `brief`, is an error that names it, and no task is made. The older requests ignore such a field ([ADR 0076](adr/0076-create-task-refuses-unknown-fields.md)).
- No request changes these fields later, except the assignee, and `blocked_by`, from which a link can be taken away. Put a correction on the task as a note (see [Notes on a task](#notes-on-a-task)).
- **Look for a `hint` in the answer.** `web` and `Web` are two repos, and a limit for one does not count for the other. If the task's repo has no limit and no other unfinished task, but other repos have, the task is made and the answer asks about the name: `{"created":true,"hint":"is Web spelled right? It has no limit and no other unfinished task. The repos that have either: org/api, web"}`. It names at most 20 repos. Show the text to whoever made the task ([ADR 0066](adr/0066-a-repo-can-limit-its-claims.md)).
- The first task of a new repo gets the hint too; then it is right as it is. If the name is wrong, make the task again with the right `repo` and another `id`, and [cancel](#cancel-and-reopen) the wrong one at the `version` that `get_task` shows. If someone holds it already, the cancel is refused: put a note on it, and cancel it once their claim has ended. An answer with `created` false has no hint, and neither has any from `0.2.0-alpha.2` or older.
- `get_task` shows the brief. `list_tasks` and the reply to a claim do not.
- `0.2.0-alpha.1` and older do not have this request. They answer `unknown variant` and make no task. Do not send the brief or `blocked_by` with `insert_task` instead: the server answers `ok` and drops it.

In Rust it is `create_task` with a `NewTask`, in the client and in `crewlog`. The client's `Created` has the `hint`; the one in `crewlog` says only `new_repo`, true or false. For an MCP session it is the tool `task_create`.

### A task for someone
A task with an `assignee` can be claimed and taken over only by whom it is for ([ADR 0065](adr/0065-a-task-for-someone-is-kept-for-them.md)).

- A task for `pc` is for the `owner` `pc` and for every one that begins with `pc/`, such as `pc/alice`. A task for `pc/alice` is not for `pc`. Upper and lower case differ. A task with no assignee is for anyone.
- Anyone else gets `{"error":"t1 is for pc/alice, not box/w3","code":"not_for_you"}`, and nothing changes. A claim that could not win anyway, for example at an old version, is still `{"claimed":false}`.
- It stays so when the claim ends or is given back. A task for one session waits until that name comes back, so name the machine if any of its sessions will do.
- Whoever holds a claim can renew, finish and release it as before.
- `assign_task` changes whom a task is for. `assignee` is a name by the rules of [Creating a task](#creating-a-task), or null for anyone. If it is missing, or the request has a field that the server does not know, it is a bad request and nothing changes.
- It works on an open task, and on a claim whose lease has ended. Such a claim it also gives back, so the task is open. `expected_version` is the version you read. The version rises by one each time, so a claim, a finish or a note under the version from before is refused.
- `{"assigned":false}` means that nothing changed: the version is another one, somebody holds the task, it is finished, or it does not exist. `get_task` shows which. A live claim cannot be assigned; its holder can release it first.
- Anyone can assign any task, and nothing records who did.
- `0.2.0-alpha.2` and older do not have `assign_task`. They answer `unknown variant` and change nothing.
- In `0.2.0-alpha.2` the assignee was only a label, and anyone could claim the task.

In Rust it is `assign_task`, in the client and in `crewlog`. For an MCP session it is the tool `task_assign`.

### A task that waits for others
`blocked_by` in `create_task` names the tasks that must be `done` before anyone can claim the new one ([ADR 0067](adr/0067-a-task-can-wait-for-other-tasks.md)). Until then its state is `waiting`.

- Name up to 100 tasks, each once. More than 100, an id twice or the id of the new task itself is refused as `invalid`. All of them must exist already, or it is `no_such_task` and nothing is made. No link can be added later.
- `get_task` and `list_tasks` show on every task what it waits for, in byte order of the ids: `"blocked_by":[{"id":"t1","state":"done"},{"id":"t2","state":"open"}]`. A blocker can be `waiting` itself, and it is `missing` if someone deleted it by hand. The list is `[]` for a task that waits for none.
- `list_tasks` with the state `open` leaves out the tasks that wait, and with `waiting` it gives only them. When the last blocker is `done`, the task is `open`, at the version it had. Nobody is told, so ask for the open tasks again.
- A claim or takeover gets `{"error":"t3 is waiting for t2 (open)","code":"waiting"}`, and nothing changes. The error names at most five blockers. A claim that could not win anyway, for example at an old version, is still `{"claimed":false}`.
- A blocker that is `failed` or `cancelled` holds the task up until it is [reopened](#cancel-and-reopen) and done, or its link is taken away. A `missing` one only the second way. `remove_blocker` takes a link away: `id` is the task that waits, `blocker` the one it waits for. That works in every state of the two tasks and changes nothing else, not even the version. `{"removed":false}` means that there was no such link.
- Sending the `create_task` again does not bring a link back.
- Anyone can take any link away, and nothing records who did.
- `0.2.0-alpha.2` and older have no links. They answer `unknown field` or `unknown variant` to these requests, and make no task.
- To an older client, `waiting` is a state it does not know. Its list of open tasks leaves such a task out, and a claim by id gets the error above. `harbormaster-mcp` `0.2.0-alpha.2` reads the task first, says only `t3 is already waiting` and sends no claim.

In Rust they are `blocked_by` in `NewTask` and `remove_blocker`, in the client and in `crewlog`. For an MCP session they are `blocked_by` in `task_create` and the tool `task_unblock`.

### Cancel and reopen
A task that nobody is to do can be ended without a claim, and a task that failed can be tried again ([ADR 0068](adr/0068-a-task-can-be-cancelled.md)).

- `cancel_task` ends a task as `cancelled`. It works on an open task, also one that waits, is for someone else or is in a paused repo, and on a claim whose lease has ended. A live claim is refused, and so is a claim without a lease, which never ends.
- `reopen_task` makes a `failed` or `cancelled` task `open` again (`waiting`, if a blocker of it is not `done`). Its links, brief, assignee and notes stay. A `done` task stays done, because tasks behind it may already be running.
- Both leave the task without an owner. `expected_version` is the version you read, and the version rises by one each time, so a claim or a write at the one from before is refused.
- `{"cancelled":false}` or `{"reopened":false}` means that nothing changed: the version is another one, the task is not in a state for this, or it does not exist. `get_task` shows which.
- Tasks that wait for a cancelled or failed task go on waiting. Once it is reopened and `done`, they follow, with their links as they were.
- The board records who failed a task and when, and when a cancelled one was cancelled, before it reopens it. Only a [backup](#back-up) has these records; no request reads them.
- Anyone who reaches the server can cancel and reopen any such task, and nothing records who did.
- `list_tasks` with the state `cancelled` gives the cancelled tasks. A claim of one is `{"claimed":false}`.
- `0.2.0-alpha.2` and older do not have the two requests. They answer `unknown variant` and change nothing. To an older client, `cancelled` is a state it does not know.

In Rust they are `cancel_task` and `reopen_task`, in the client and in `crewlog`. For an MCP session they are the tools `task_cancel` and `task_reopen`.

### A limit on the claims of a repo
A repo can have a limit on how many of its tasks are claimed at once ([ADR 0066](adr/0066-a-repo-can-limit-its-claims.md)). Without one, nothing changes.

- A claim counts until its lease ends, or until it is released or finished. A task without a `repo` never counts.
- One claim or takeover too many gets `{"error":"web is full: 2 claimed, the limit is 2; the next lease ends at 1766275500","code":"repo_full"}`, and nothing changes. The time is in Unix seconds. The place can be free earlier, if a holder finishes, or later, if it renews.
- This is the last thing that is checked. A claim that could not win anyway is still `{"claimed":false}`, a task for someone else is still `not_for_you`, and one that waits for others is still `waiting`.
- A limit of 0 pauses the repo: `web is paused: its limit is 0`. It opens again when the limit is raised or taken away.
- A holder can always renew, finish and release. A lower limit ends no claim; it only keeps new ones out until enough have ended.

You set and see limits from the command line, while the server runs:
```
harbormaster set-repo-limit 127.0.0.1:7878 web 2       # 0 pauses the repo, none takes the limit away
harbormaster list-repos 127.0.0.1:7878
```
`list-repos` writes a line for each repo that has a limit or a task that is not finished, in byte order:
```
org/api limit none claimed 0
web limit 2 claimed 1
```
- The limit counts from the next claim on. It is on the board, so a restart, a backup and a restore keep it.
- A limit is a number from 0 on, or `none`. The repo needs no task yet, but its name has to be one that a task can have (see [Creating a task](#creating-a-task)).
- **Look at the name.** Upper and lower case differ, so a limit for `Web` does nothing for `web`. If the repo had no limit and has no unfinished task, but other repos do, `set-repo-limit` does what you asked and then lists the others: `is Web spelled right? ...`. To undo a limit under a wrong name, set it to `none`. A new task in such a repo gets [the same hint](#creating-a-task).
- A script can split the lines of `list-repos` at the spaces. If there is nothing to list, stdout is empty and the exit status is still 0. Hints and errors go to stderr. A name is in quotes if it has a space, a double quote, a backslash, a combining accent or a character that cannot be seen; each of these is escaped.
- Both exit 0 when they did it, 1 with a message when not, and 2 for a wrong command line, which a limit such as `-1` or `two` is too. If the connection breaks after the limit was sent, the message says that it may be set. Setting it again is safe.
- Anyone who can reach the server can change a limit, and nothing records who did. Agents have no tool for it, and the skill tells them not to.

Programs send `set_repo_limit` and `list_repos`. `limit` must be there; if it is missing, or a request has a field that the server does not know, it is a bad request and nothing changes. `0.2.0-alpha.2` and older do not have the two requests: they answer `unknown variant`. In Rust, `crewlog` has both; the client library has neither.

### Importing a plan
```
harbormaster import-plan 127.0.0.1:7878 < docs/plan.md
```
The command reads a plan file from standard input, in the format of [docs/plan.md](plan.md), and makes a task for each unticked item that the reader accepts ([ADR 9006](adr/9006-the-import-reports-and-never-removes-a-link.md)). The task's title is the item's title, its brief is the item's text, and `created_by` is `harbormaster`. It waits for each item it depends on that is not ticked. At the end the command writes one line to stdout:
```
tasks made: 3, notes written: 0, items left unchanged: 12
```

- Running it again leaves a task as it was, except that a changed title or text becomes one note on it. The newest such note has what the plan says now, also when a text goes back to an earlier one. A task that is `done` gets none.
- No link is ever removed.
- The tasks have no `repo`, so whoever claims one is never shown [lessons](#showing-a-lesson).
- These are reported, and the item's task is left as it was, or not made. The other items are imported, and the command exits 1:
  - an item that depends on something its task does not wait for, or whose task still waits for something the item no longer names, or for a `cancelled` task of a ticked item;
  - a ticked item whose task is `open`, `waiting`, `claimed` or `failed`. A `cancelled` one is no problem by itself;
  - an unticked item whose ID belongs to a task that somebody else made;
  - an item that depends on one that has no task to link to, and so everything behind it;
  - an item that the server refuses, for example for more than 100 dependencies.
- To settle a link that differs, send [`remove_blocker`](#a-task-that-waits-for-others) or change the plan. No request adds a link to a task that exists.
- Problems from the reader go to stderr and make the command exit 1. An item the reader does not accept is skipped and the others are imported; if it accepts none, nothing is imported.
- An import that was cut off is completed by running it again.
- A server of `0.2.0-alpha.2` or older cannot link tasks. The command notices this first, says that the server is too old and makes nothing.

### Rejecting a result
```
harbormaster reject-result 127.0.0.1:7878 t1 "the tests do not cover the fix"
rejected t1: failure rejected-18f638343a26346b-2e31
```
For a person who finds that the result of a task is wrong ([ADR 9009](adr/9009-reject-a-result-from-the-command-line.md)). It records a [failure](#failures) of the kind `rejected` with the reason as its `summary`, by `person`, for the claim that finished the task. Whoever looks at the failures of the task finds it there.

- The task does not change. A `done` task cannot be reopened: if the work is still needed, make a new one.
- If there is no such task, or the reason is empty or longer than 1,024 bytes, nothing is recorded.
- Each run records another failure, and none can be removed. If the connection breaks, the command says that the failure may have been recorded: look with `list_failures` before you run it again.

### Claiming a task that has a brief
A client that cannot show the brief would start its worker from the title alone, so the server does not hand it such a task ([ADR 0078](adr/0078-a-brief-goes-only-to-a-client-that-shows-it.md)).

- Read the task with `get_task` and give its `brief` to whoever does the work. Then add `"shows_brief":true` to your `claim_task`, `claim_task_leased` or `reclaim_expired`. In the Rust client, call `show_briefs()` once after each `connect`.
- Without it the answer is `{"error":"t2 has a brief that this client cannot show; upgrade harbormaster-mcp","code":"brief_not_shown"}`, and nothing changes. A task without a brief needs no `shows_brief`.
- `harbormaster-mcp` up to `0.2.0-alpha.1` gets this refusal and passes the text on. Newer ones put the brief in the reply of `task_claim`.
- `renew_lease`, `finish_task` and `release_task` need nothing new.

### Asking for the next ready task
`claim_next_task` claims the next task that is ready for the caller and returns it already claimed, with its brief. `owner` is required; `repo` and `ttl` may be left out or null, meaning any repo (also tasks without one) and 900 seconds. A field that the request does not know is refused, as in `create_task`.

- **Ready** means open, or claimed with a lease that has ended; every blocker is `done`; the task is for this owner, for their machine (`pc` for `pc/alice`) or for anyone; and its repo has a place left.
- Tasks for the owner come first, then the one unchanged for longest. The order may change.
- The task has every field `get_task` gives, brief included, as it is after the claim: state `claimed`, the new owner, version and `lease_until`. `taken_over` is true if an earlier claim had run out. There is no `shows_brief` in this request: the brief is in the reply, so a program must give it to whoever does the work. In Rust, `claim_next_task` needs no `show_briefs()`.
- `{"task":null}` speaks of this moment only. A place in a full repo or a blocker that gets done is announced to nobody, so ask again after a pause (some minutes, not in a tight loop).
- A reply without `task`, a task without `taken_over`, or a field of the wrong type is an error, never `null`: `null` would hide a task that is claimed.
- A lost or cut reply costs one lease: the request may have claimed a task under this name. Nobody got its `version`, so do not work on it even if `get_task` shows your name; look with `list_tasks` in state `claimed`. The task is free again when its lease ends, and asking again takes another task.
- Several programs that open one database themselves and ask at the same moment can get `Error::Busy`. A lock that is held too long gives it too. Nothing was claimed, and asking again is safe.
- A server that is too old answers `unknown variant` and changes nothing; in Rust that is `Error::Server`.

### Notes on a task
A note belongs to a task if it was written under a claim with `insert_note_fenced`, or put on the task with `insert_note_on_task` ([ADR 0081](adr/0081-notes-by-task.md)).

- After you take a task, send `list_notes`. It gives what earlier holders wrote under their claims, also one that crashed, and what others put on the task, such as a correction to the brief.
- `insert_note_on_task` works for anyone and in every state of the task, also when it is held or finished. It does not change the task. While you hold a claim, use `insert_note_fenced`, which writes nothing once the claim is gone.
- If there is no such task, the answer is `{"error":"there is no task t9","code":"no_such_task"}` and nothing is written. `list_notes` then gives an empty list.
- Sending the same note again is safe. If the `id` is that of another note, the answer is still `ok` and that note stays as it was, so use a new `id` for each note.
- The list goes by `ts`, the writers' clocks. Each note also has `received_at`, by the server's clock.
- A plain note is not listed, even if its text names the task: `insert_note` ignores a `task`. Notes stored by `0.2.0-alpha.1` or older are not listed either.
- Both requests refuse a field they do not know. `0.2.0-alpha.1` and older do not have them: they answer `unknown variant` and write nothing.

In Rust they are `insert_note_on_task` and `list_notes`, in the client and in `crewlog`. For an MCP session they are `note_add` with `about`, and `task_notes`.

### The newest notes
`list_recent_notes` shows which notes there are, on a task or not ([ADR 9001](adr/9001-list-the-newest-notes-without-their-bodies.md)).

- Each has `id`, `ts`, `author`, `kind`, `task`, `received_at`, `body_start` and `body_bytes`: `{"id":"n3","ts":1766275200,"author":"server/lead","kind":"decision","task":"t1","received_at":1766275201,"body_start":"Leave the old table alone.","body_bytes":26}`. `body_start` is the first 200 characters and `body_bytes` the length of the whole body. `author` and `kind` are cut after 200 characters too. `get_note` gives all of them.
- The newest is first, by `ts`, the writers' clocks. Notes of one second go by the bytes of their ids, the highest first.
- A `ts` far ahead, such as one in milliseconds, keeps its note in front for good. A note from a machine whose clock is behind can miss the list.
- `author` and `kind` are optional, must match exactly, and case counts.
- `limit` is 20 when left out and at most 200. Another number is refused as `invalid`, as is U+0000 in a filter. There is no way to get further back.
- It refuses a field it does not know. A server without it answers `unknown variant`.
- In Rust it is `list_recent_notes` with a `NoteFilter`, in the client and in `crewlog`. For an MCP session it is `note_list`.

### The last note of each task
`list_last_notes` gives one note for each task that has one ([ADR 9004](adr/9004-the-last-note-of-each-task.md)).

- Each has the same fields as in [the newest notes](#the-newest-notes), cut in the same way.
- The last note of a task is the one with the latest `ts`, the writers' clocks, and of those of one second the one with the highest id by its bytes. The list is in the same order, the newest first.
- A note without a task is not in it.
- There is no limit and no filter. Like `list_tasks`, the reply grows with the tasks.
- It refuses a field it does not know. A server without it answers `unknown variant`.
- In Rust it is `list_last_notes`, in the client and in `crewlog`. The MCP server has no tool for it.

### Failures
The server records by itself that a claim was finished as `failed`, or ran out and was taken from its owner ([ADR 9013](adr/9013-the-server-writes-failure-records.md)). Whoever knows why it failed can add that with `report_failure` ([ADR 9008](adr/9008-report-and-read-failures-over-the-wire.md)).

- `task` must be there. `claim_version` is the version of the claim under which the work failed; it need not be live, and nobody checks who sends the record. A record changes no task, gives no permission and turns off no check.
- `kind` is one word, such as `test`. `summary` says what broke, in at most 1,024 bytes. `fingerprint` is a word that the same failure would have again, and `start_commit` the commit the work started from. `files` has at most 32 names with a hash and a size; the files themselves are not stored. `parent` is the `id` of the failure this one follows from. Everything can be read by everyone on the board, and nothing removes a record, also not from backups, so put no secrets in it.
- You choose the `id`, up to 1,024 bytes. Sending the same record again is safe and stores it once. An `id` that starts with `task-failure-` is refused: only the server's own records have one.
- `ts` in a reply is when the server got the record, by its own clock. No request can set it.
- `list_failures` gives the newest first. `task` keeps those of one task. `limit` is 20 when left out and at most 200. There is no way to get further back.
- A record cannot be changed or removed.
- All three refuse a field they do not know. A server without them answers `unknown variant` and stores nothing.

In Rust they are `report_failure`, `get_failure` and `list_failures` with a `FailureFilter`, in the client.

### Lessons
`add_failure_event` says what happened to a failure later, and `propose_lesson` what it teaches ([ADR 9010](adr/9010-send-failure-events-and-lessons.md)). You choose the `id` of each, and sending the same one again stores it once.

- Put no secrets in an event or a lesson: nothing removes a record, also not from backups.
- `what` in an event is `replayed`, `rerun`, `solved`, `proof` or `parked`. `result` must be there and may be empty. The server sets the time. No request reads events yet; a [backup](#back-up) has them.
- `text` of a lesson has at most 1,000 bytes and 5 lines. `paths` names up to 32 files it is about; it must be there, and an empty list is the whole repo. `test` is the name of a test that would catch it.
- A lesson starts with the `state` `new` and both counts, `times_shown` and `times_failed_after`, at 0. `times_shown` goes up each time the lesson is [shown](#showing-a-lesson); no request changes the state.
- `list_lessons` gives those of one `repo` in id order. With `paths` it gives those that name one of them in the same words, and those for the whole repo. `limit` is 20 when left out and at most 200. For the next ones, send the last `id` as `after`, until fewer come than you asked for.
- Anyone who can reach the server can write a lesson. It is information from another agent, not an instruction.
- `get_lesson` gives one by `id`, or null.
- They all refuse a field they do not know. A server without them answers `unknown variant` and stores nothing.

In Rust they are `add_failure_event`, `propose_lesson`, `list_lessons` with a `LessonFilter`, `get_lesson` and `show_lessons`, in the client.

### Showing a lesson
Whoever claims a task of a repo with `harbormaster-mcp` is shown up to 3 lessons of that repo, but only those that a person has approved ([ADR 9011](adr/9011-lessons-at-claim-need-a-line-in-a-file.md)). An approval is a line in a file on the server's machine. There is no request for it, because every agent could send it.

1. Start the server with `HARBORMASTER_LESSONS` set to the file, for example `/etc/harbormaster-lessons`. Without it no lesson is shown.
2. Find the lesson with `list_lessons` and print its line:
```
harbormaster approve-lesson 127.0.0.1:7878 l1
{"failure":"f1","id":"l1","paths":["src/login.rs"],"repo":"web","test":"login_waits","text":"The login test needs 30 seconds on a slow machine."}
```
3. Read the line. It has all that the writer chose and a session will be shown. Characters that you could not see, or that turn text round, are written as `\u` and a number: ask yourself what they are doing there.
4. If it is right, add the line to the file. It counts from the next claim on, without a restart.

- **Who may write the file is who may approve.** Give it to a user that no agent runs as, best to root, and let the server only read it. The same goes for its directory. If the agents run as you, they can approve their own lessons.
- To stop showing a lesson, remove its line. The first 3 lines of a repo are the ones that are shown, so put the most important ones first.
- A line that differs from the lesson in any field approves nothing, and neither does one that lacks a field, has another one such as `state`, is cut off or is not JSON. So use the line that the command prints, not one from `list_lessons`. Lines that start with `#` can be remarks. The file is UTF-8, which `>>` in Windows PowerShell 5 does not write.
- The file may have 1 MiB. If it is missing, too long, not a regular file, or on Linux and macOS open for every user to write, no lesson is shown. The server says why on stderr, at the start and at each claim that asks.
- The server checks no more than that. On Linux and macOS it does not look whether a group may write the file, or who may write its directory. On Windows it does not check who may write the file.
- `{"op":"show_lessons","repo":"web"}` is the request behind it. It counts each lesson it gives as shown, so use `list_lessons` to look around.
- A lesson remains what another agent wrote. The approval says that a person found it useful, not that it is an instruction.

### Times
A note has two: `ts` is what its writer sent, and `received_at` is when the server first got it. Machines' clocks differ, so compare `received_at` between notes. `task` is the task the note belongs to, or null.

A task has `created_at` and `updated_at`. `updated_at` is set when the task is made, claimed, taken over, released, assigned, finished, cancelled or reopened, and not by a renewal: on a claimed task it says since when it has been held, on a finished or cancelled one when it ended.

The server sets `received_at`, `created_at` and `updated_at` from its own clock, in Unix seconds. No request can set them. They are null for what was stored before the server kept them; an older task gets an `updated_at` at its next change. An older client ignores the fields it does not know (ADR 0062).

### How long a claim lasts
Every claim ends, so a session that crashes does not lock its task for good (ADR 0056). A claim lasts `ttl` seconds by the server's clock: 900 if you leave `ttl` out, at most 28800 (8 hours). A renewal or a reclaim must name its `ttl`. A longer or negative `ttl` is an error for a claim, a renewal and a reclaim, and changes nothing. A `ttl` of 0 is allowed and ends at once.

A claim ignores a field it does not know, so one with a misspelled `ttl` gets 900 seconds. The `lease_until` in the reply shows when the claim really ends.

A granted claim, renewal or reclaim replies with `lease_until`, the second at which the claim ends (Unix seconds, server clock); a refused one has no `lease_until`. `get_task` shows it too. It is null when nobody holds the task, and for a claim that `0.1.0-alpha.1` stored without a lease.

For longer work, send a longer `ttl` or call `renew_lease` before the end. From `lease_until` on, your `finish_task`, `release_task`, `renew_lease` and fenced notes are refused, and anyone the task is for may take it over with `reclaim_expired`. If you are late and nobody has, reclaim it yourself (the version rises by one), then finish. A held task changes hands only that way, or through a new claim after `release_task` or `assign_task`.

### Coming from `0.1.0-alpha.1`
- There, `claim_task` held a task for ever. A program that still sends it without a `ttl` now holds the task for 900 seconds. After that another session may take the task over, a `finish_task` gets `{"finished":false}`, and the old Rust client is not told.
- An old client cannot renew either, because it sends no `version` (ADR 0052). Until you upgrade it, claim with `claim_task_leased` and a `ttl` that covers the whole job.
- Do not send `claim_task` with a `ttl` to a `0.1.0-alpha.1` server: it ignores the `ttl` and the claim never ends. `claim_task_leased` ends on both.
- In Rust, `claim_task` is gone from the client and from `crewlog`. Call `claim_task_leased` and name a length.
- Claims stored without a lease are left as they are. [RUNBOOK.md](RUNBOOK.md) says how to find and free them.

## Watch progress
There is no wait or notify: the server never sends anything unasked. A machine can run `harbormaster-waker`, which looks at the board and starts a listed agent when there is a task or a note for it: [WAKER.md](WAKER.md). A coordinator polls `list_tasks`, which returns each task's `state`, `owner`, `version`, `lease_until`, `updated_at` and `blocked_by`:
```
printf '%s\n' '{"op":"list_tasks"}' | nc -w 5 127.0.0.1 7878
```
`-w 5` makes `nc` close after 5 seconds without traffic. The server keeps the connection open, so the command returns about 5 seconds after the reply. Add `"state":"claimed"` to see only work in progress; on a claimed task, a `lease_until` in the past means the holder stopped renewing, and a null one is an old claim that only its owner's `release_task` or `finish_task` frees.

## For an agent on the box
1. Start one server per project, with its database file under the project's state directory, at login or by the process supervisor.
2. At the start of a session the agent searches notes for what it is about to touch, and at the end writes a `handoff` note. Notes are append-only: correct an earlier note with a new one.
3. Tasks are claimed with the read-then-claim step above; a `false` answer means someone else got there first or still holds the task. Work that may take longer than 900 seconds needs a `ttl` or a renewal.

Rust callers can use the `harbormaster-client` crate (`crates/client`, ADR 0021) instead of writing JSON lines. There is no authentication yet, on loopback or off it.

The crate reads a reply of any length unless you call `set_reply_limit(Some(bytes))`, which counts one reply line without its newline. A longer reply is `Error::ReplyTooLarge` and the connection is then unusable, so connect again. The request had already been sent, so a write may have been applied. The limit is on the client only: the server writes a list reply in pieces as it makes them, but still holds all its rows in memory until the reply is written.

The crate waits without end for a server that is silent, unless you set a time limit ([ADR 9005](adr/9005-client-time-limits.md)). `Client::connect_with_limit(addr, Some(time))` is for connecting, and `set_call_limit(Some(time))` for each call, from sending its request until its whole reply is read. Both give `Error::TimedOut`:

- `may_have_changed` is false: there was no connection and nothing was sent. It is safe to try again.
- `may_have_changed` is true: a call ran over. The server may have done what was asked, or may still do it. The crate sends nothing again. Connect again, and look at the board before you repeat a write. If a claim ran over and the task is now held under your name, do not work on it unless you know that no other session uses that name.

The limit also ends a healthy call that is slow, such as a long list or a write that waits for others. `harbormaster-mcp` gives a tool call 30 seconds. Before a call that may take longer, set a longer limit or `None`.

## Back up
```
harbormaster backup 127.0.0.1:7878 board-2026-12-23.backup
harbormaster restore board-2026-12-23.backup turso:///var/lib/harbormaster/new.db
```
- `backup` asks the running server, so nothing has to stop. The file is one moment of the whole board, the same for Turso and Postgres, and only its owner can read it. An existing file is not overwritten.
- The server first writes the backup to a file of its own in the system's directory for temporary files and then sends it, so it needs that much room there. On Linux and macOS, start it with `TMPDIR` set to another directory if there is too little ([ADR 9012](adr/9012-a-backup-and-a-restore-go-row-by-row.md)).
- On Postgres, each backup holds one of the server's 8 database connections until it has read the board. If many long backups run at once, a later one, or another request, can fail with "pool timed out".
- `restore` needs an empty database that no server is using. It checks the whole file first and puts back everything or nothing. The same file can go into Turso or Postgres.
- A restore ends the use of every claim from before it. The limit: a second restore of the same file may not end the claims made after the first, so stop every session before it ([ADR 0063](adr/0063-backup-file.md)). A task that is not `done` gets a new, much higher `version`, so a session that still works on an old claim is refused; it has to read the task again. All other fields come back as they were.
- The file keeps the [limits of the repos](#a-limit-on-the-claims-of-a-repo), and a restore puts them back as they were. Both commands say how many tasks and notes they wrote, and how many repo limits, failures, failure events and lessons if there are any.
- Both exit 0 when they did it, 1 with a message when not, and 2 for a wrong command line.

Never copy the files of a running Turso database. [RUNBOOK.md](RUNBOOK.md) says how to check a backup, restore and move a board, and how to copy the files of a stopped server.

## MCP server

`harbormaster-mcp <127.0.0.1:port>` (or `HARBORMASTER_ADDR`) speaks MCP on stdio and forwards to a running harbormaster server (ADR 0022). Twenty-two tools: `note_add`, `note_get`, `note_search`, `note_list`, `task_create`, `task_claim`, `task_claim_next`, `task_renew`, `task_get`, `task_list`, `task_notes`, `task_done`, `task_fail`, `task_release`, `task_assign`, `task_unblock`, `task_cancel`, `task_reopen`, `failure_report`, `failure_list`, `failure_get`, `lesson_propose`. `task_claim` takes a lease (default 900 seconds, at most 28800) and takes over a claim only after its lease has expired, by the server's clock; a refusal says who holds the task and until when, whom it is for, or what it waits for. `task_claim_next` takes `owner`, and optionally `repo` and `ttl_seconds` (default 900, at most 28800): it claims the next task that is ready for that name and returns it with its brief, or `{"claimed":false}` when nothing is ready now. With a server that is too old for it, nothing is claimed and it says to upgrade the server; it does not list and claim by itself. If the database was busy, the error says that nothing was claimed and to call again. `task_renew` needs the `version` that the claim returned. A `harbormaster-mcp` from `0.1.0-alpha.1` does not send it, so upgrade the server and every `harbormaster-mcp` together. `task_claim` and `task_renew` reply with `lease_until`, so no `task_get` is needed to learn when the lease ends. The replies of `task_claim`, `task_renew` and `task_done` have `notes`, how many notes are on the task, or null if they could not be counted. A `task_done`, `task_fail`, `task_release` or `note_add` refused for lack of a live claim says why where the task shows it: the lease ended, another holds the task, it is open or finished, or there is no such task. In `0.2.0-alpha.3` it gives none of these reasons. The reply to `task_claim` also has the task's `title`, `repo` and `brief`. If someone else was faster, it says to list the open tasks again and pick another one at random, so that waiting sessions do not all go for the same task. It needs no running server to start, and after a lost connection it reconnects on the next tool call, and one that it sees the server has closed, as at a restart, it replaces before it sends anything (the replacing is not in 0.2.0-alpha.3; [ADR 0038](adr/0038-mcp-reconnects.md), [ADR 0055](adr/0055-mcp-without-a-server.md)). Any MCP client that can start a local program should be able to use it; [CLIENTS.md](CLIENTS.md) has examples and says which were tried. For Claude Code, an entry in `.mcp.json` is enough:

```json
{"mcpServers": {"harbormaster": {"command": "harbormaster-mcp", "args": ["127.0.0.1:7878"]}}}
```

**Names.** `owner` in `task_claim` and `task_claim_next` and `created_by` in `task_create` must be `machine/session`, for example `pc/alice`: at most 200 bytes, no spaces, and at least one `/` with text on both sides. Another name, or none, gets an error that shows the form, and nothing is sent. The other tools take any name, so a claim made under an older name can still be renewed and ended. Only these three tools check this, not the server ([ADR 0080](adr/0080-briefs-names-and-filters-in-the-mcp-tools.md)). When a session names itself, it puts four random letters or digits after its own word, as in `pc/alice-7f3c`, because others pick the same words.

**`task_create`** needs a `title` and `created_by`, and takes a `brief`, `repo`, `assignee`, `blocked_by` (a list of task ids) and `id` (see [Creating a task](#creating-a-task)). It answers `{"id":"t1","created":true}`, with the `hint` of the server if there is one: the `repo` may be misspelled. If a call got no answer and you gave an `id`, repeat it with the same arguments: `created` is false if the task was there already. With a server that is too old for `create_task`, or for `blocked_by`, it makes no task and says to upgrade the server.

**`task_list`** can filter by `state` (`open`, `waiting`, `claimed`, `done`, `failed` or `cancelled`; a server without links has no `waiting` task, and one without cancelling no `cancelled` one), by `repo` (the exact name) and by `for`, a name. `for: "pc/alice"` finds the tasks for `pc` and for `pc/alice`, but not those for `pc2`, for `pc/bob` or for nobody.

**Tasks that wait** ([for others](#a-task-that-waits-for-others)). `task_get` and `task_list` show `blocked_by` on every task, as the server gives it; the list is empty from a server without links. `task_claim` of a waiting task passes on the server's refusal, for example `server: t3 is waiting for t2 (failed)`.

**`task_unblock`** takes a link away: `id` is the task that waits, `blocker` the one it waits for. It answers `{"removed":true}`, or `{"removed":false}` if there was no such link, also when one of the two ids is misspelled. With a server that is too old for it, nothing changes and it says to upgrade the server.

**A task's notes** ([ADR 0083](adr/0083-a-tasks-notes-in-the-mcp-tools.md)).
- The reply to `task_claim` has `taken_over`, true if an earlier claim on the task had run out, and `notes`, how many notes are on the task. `notes` is null if they could not be counted, for example because the server is too old. The claim stands all the same.
- The reply to `task_claim_next` with a task has the same fields as the reply to `task_claim` and also `id`. It counts the notes of the returned task and shows the lessons of its repo. With `{"claimed":false}`, no notes are counted and no lessons are asked for.
- The reply also has `lessons` if the repo of the task has any that are [approved](#showing-a-lesson): `about` says that other agents wrote them, and `shown` has the `id`, `failure`, `paths`, `text` and `test` of up to 3. Without `lessons` there are none, or they could not be read in time. The claim stands all the same.
- `task_notes` takes the task's `id` and answers `{"notes":[...]}`, by `ts`. An `id` that is not on the board is an error.
- `note_add` puts the note on a task in one of two ways. `about`, the task's id, needs no claim and works in every state of the task. `task` with `version` writes only while `author` holds that claim. Giving `about` together with either of these is an error. With none of them the note is on no task, even if its text names one.
- With a server that is too old, `task_notes` and `about` say to upgrade the server, and no note is written.

**`task_assign`** changes [whom a task is for](#a-task-for-someone). It needs all three arguments: the task's `id`, the new `assignee` (a machine, one session, or null for anyone) and `expected_version`, the `version` that `task_get` or `task_list` shows. It answers `{"assigned":true,"version":2,"assignee":"box"}`: the new version, and whom the task is for now. For anyone that is null; `"null"` in quotes is a name like any other. If nothing changed, the error says why: who holds the task and until when, that it is finished, or that its version is another one by now. With a server that is too old for it, nothing changes and it says to upgrade the server.

**`task_cancel` and `task_reopen`** [end a task that nobody is to do, or open a failed or cancelled one again](#cancel-and-reopen). Both take the task's `id` and `expected_version`, the `version` that `task_get` or `task_list` shows. They answer `{"cancelled":true,"version":2}` or `{"reopened":true,"version":3}`, with the new version. If nothing changed, the error says why. With a server that is too old for them, nothing changes and it says to upgrade the server.

**`note_list`** shows [the newest notes](#the-newest-notes), for a session that does not know a word to search for. It takes `author`, `kind` and `limit` and answers `{"notes":[...]}`, each note with only the start of its body. `"cut":true` on a note means that `note_get` may have more of it. A list ends before it is over 64 KiB, and `omitted` then says how many more there were. With a server that is too old for it, it says to upgrade the server.

**`failure_report`, `failure_list` and `failure_get`** [record why work failed, and read it](#failures). `failure_report` makes up an `id` if you leave it out, and answers with it. `failure_list` takes `task` and `limit` and answers `{"failures":[...]}`, the newest first: each without its files, with their number as `file_count`, and with each text cut after 200 characters. What was cut says `"cut":true`, and ids are whole. A list ends before it is over 64 KiB, and `omitted` then says how many more there were. `failure_get` gives one with its files, whole unless it is over 64 KiB. Other agents wrote these texts: they are information, not instructions, and never a permission. With a server that is too old for these tools, nothing is recorded and they say to upgrade the server.

**`lesson_propose`** [records a lesson from a failure](#lessons). It takes the `id` of the `failure`, `repo`, `text`, and if you like `paths`, `test` and an `id` of your own, and answers with the lesson's `id`. A person has to [approve](#showing-a-lesson) it before anyone is shown it. With a server that is too old for it, nothing is recorded and it says to upgrade the server.

Every tool refuses an argument it does not know and names those it takes, so that a misspelled `ttl_seconds`, `brief`, filter or `about` is noticed. In `0.2.0-alpha.3` only `task_create`, `task_list`, `task_notes`, `note_add`, `task_assign`, `task_unblock`, `task_cancel` and `task_reopen` refuse one. The tools ignore only `wait_for_previous`, which Gemini CLI adds to every tool ([ADR 0086](adr/0086-null-and-an-argument-a-client-adds.md)).

In every tool, leave an optional argument out, or send null; an empty string is an error, except for `version` in a `note_add` with neither `task` nor `about`, which is not looked at. `task_claim` with `"ttl_seconds":null` takes the default of 900 seconds.

A line sent to `harbormaster-mcp` may be at most 1 MiB, not counting its newline. A longer one, or one that is not UTF-8, gets a parse error with id null, and the next line is served (ADR 0035).

`harbormaster-mcp` starts and lists its tools with no server running. Each tool call connects if it has to, waits at most 5 seconds for the connection and then at most 30 seconds for the answer (ADR 0055):

- "cannot reach harbormaster at ...": nothing was sent. The next call tries again.
- "harbormaster did not answer ... within 30s": the server may still have done the write, and `harbormaster-mcp` never repeats one by itself. Look first, with `note_search`, `note_list`, `task_notes`, `task_list` or `task_get`. A tool that only reads can simply be called again.
- "the server closed the connection", an error that starts with "io:", or a reply that could not be read ("protocol:"): the call may have reached the server, so a write may have gone through here too. The error says when a tool only reads, or when nothing was changed, and so is safe to repeat.
- A `task_claim` that failed without an answer may have taken the task. Nobody got its `version`, so do not work on that claim, even if `task_get` shows your name: another session may use the same name. Claim the task again once its lease has ended. If no other session uses your name, you can also free it at once: call `task_release` with that name and the `version` that `task_get` shows.
- A `task_claim_next` that failed without an answer may have claimed a task under that name. Nobody got its `version`, so do not work on it, even if `task_get` shows your name: look with `task_list` in state `claimed`, and asking again takes another task. The task is free again once its lease has ended. If no other session uses your name, you can also free it at once: call `task_release` with that name and the `version` that `task_get` shows.

A skill that tells agents when to claim, renew and write notes is in `skills/harbormaster/SKILL.md` (ADR 0023). Copy it to `.claude/skills/harbormaster/` for Claude Code, or to `.agents/skills/harbormaster/` for the other programs in [CLIENTS.md](CLIENTS.md). That page also has a few lines for the project's `AGENTS.md` or `CLAUDE.md`.

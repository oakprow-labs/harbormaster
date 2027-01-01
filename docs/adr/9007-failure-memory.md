# 9007. Failure memory: failures, their events and lessons, with schema number 7

Status: proposed, 2026-12-29.

## Context

harbormaster keeps tasks, notes and how a task ended, but not why work failed or what
was learned from it. A failure record has to stay as it was when it happened. Its
history is a list of later events, and a lesson can be shown to later work and watched
after it is shown.

## Decision

- Schema number 7 adds three tables, in both Turso and Postgres. An older database
  upgrades with every row it has kept. A server that reads the schema number refuses a database at 7
  through the rule of [ADR 0059](0059-schema-number.md).
- `failures(id, task, claim_version, kind, author, ts, start_commit, fingerprint,
  summary, files, parent)` holds one row per failure. `files` is a JSON array of
  `{name, hash, size}` objects; the file contents stay outside the database. A failure is
  never changed or deleted.
- `failure_events(id, failure, ts, what, author, result)` holds what happened later to a
  failure. `what` is one of `replayed`, `rerun`, `solved`, `proof` or `parked`. Events
  are only added.
- `lessons(id, failure, repo, paths, text, state, times_shown, times_failed_after, test)`
  holds a lesson learned from a failure. `paths` is a JSON array of path strings. `state` is
  `new`, `active` or `parked`, and `new` for a new lesson. `test`, which may be NULL,
  names the test that the lesson promises.
- The writer chooses each `id`, the key of its table, so that a record sent again after a
  lost reply is stored once. Another record with the id is refused as `already_exists`,
  with the first field that differs. For a lesson the state and the counts are not
  compared, since they may have moved.
- An insert refuses a failure whose `task` is not there as `no_such_task`, an event or a
  lesson of a failure that is not there, and a failure whose `parent` is not there, as
  `no_such_failure`, in the statement that writes. A failure cannot be its own parent. A
  restore takes such records, so that a board with a row removed by hand can still be
  restored.
- Every field has a limit, in bytes: ids, `task`, file names, paths and `test` 1,024;
  `summary` and `result` 1,024; `kind`, `author`, `repo`, `start_commit`, `fingerprint` and file
  hashes 200; a lesson's `text` 1,000 and 5 lines. A failure names at most 32 files and a
  lesson at most 32 paths. `kind`, `repo`, `start_commit` and `fingerprint` are names as
  in [ADR 0060](0060-refusal-codes-and-portable-text.md). `task` and `author` take what a
  task id and a claim owner may be: any text without U+0000, also none, up to the limit.
  Other text is not only white space and has no control character or line end but line
  feed and tab. `start_commit`, `fingerprint` and `result` may be empty, and `test` may
  be NULL; nothing else may. A size, a count and `claim_version` are 0 or more. A restore
  and a backup file are checked in the same way, and a refusal names the record.
- `count_lesson_shown` and `count_lesson_failed_after` add one in the database and stop
  at the largest integer, so two callers at once both count.
- Records of a removed task stay: nothing removes a failure, event or lesson with its
  task.
- `failure_events` has an index on `failure`, made as in
  [ADR 0151](0151-index-the-unfinished-tasks-by-repo.md) and no schema step.
- A `Snapshot` carries `failures`, `failure_events` and `lessons` in a fixed order.
  `restore` keeps them and refuses a database that has any. A backup file writes one line
  type for each table: `failure`, `failure_event` and `lesson`. Its last line counts all
  three. Files with a schema below 7 may not have those lines and are still read.
- The types, their checks and limits are in `failures.rs`, and the JSON of the two array
  columns in `json.rs`.

## Decided for the whole feature

This covers the records and their tables, the records that the server makes, the requests and tools, and how a lesson is approved and shown.

Records and limits:

- Tables `failures`, `failure_events`, `lessons`; backup lines `failure`, `failure_event`, `lesson`; events `replayed`, `rerun`, `solved`, `proof`, `parked`; lesson states `new`, `active`, `parked`.
- Anyone who reaches the server may record a failure, an event or a proposed lesson, under any name. No request changes or removes what was written; only the two counts of a lesson rise. No request reads events yet.
- Limits in bytes: ids, task, file names, paths, test name, summary and result 1,024; kind, author, repo, commit, fingerprint and file hash 200; a lesson 1,000 and 5 lines; 32 files and 32 paths. A stricter limit or rule would make old backups unreadable.
- A failure must name a task that is there; a lesson need not name a test. Rejected: a failure of any id; a test in every lesson.
- The two lists in `files` and `paths` are written as ordinary JSON by code of our own. Rejected: `serde_json` in `crewlog`.
- The same record sent again is stored once, and another one under its id is refused. Rejected: a new record for each send.

The server's own records:

- A finish as `failed` records `failed`; a claim whose time ran out, when the task is then taken over, assigned or cancelled, records `lapsed`. Their ids start with `task-failure-`, which no client may use. Giving a task back in time records nothing.
- If the record cannot be saved, the task does not change. Rejected: writing it afterwards.
- On Postgres a failed finish, an assignment and a cancellation answer busy after 5 seconds behind a lock. Rejected: waiting without end.
- Each such change takes about 1 to 1.5 ms more, as measured on Turso.
- A worker's name over 200 bytes is cut in the record, and a task whose id is over 1,024 bytes gets none. Rejected: refusing the change.

Requests, tools and commands:

- Requests `report_failure`, `get_failure`, `list_failures`, `add_failure_event`, `propose_lesson`, `list_lessons`, `get_lesson`, `show_lessons`; refusal `no_such_failure`. The server sets the time of a failure and of an event.
- Agent tools `failure_report`, `failure_list`, `failure_get`, `lesson_propose`.
- In Rust, `crewlog` and the client: `Failure`, `FailureFile`, `FailureFilter`, `FailureEvent`, `Lesson`, `LessonFilter`; the client has a method for each request.
- In `crewlog` only: the store methods under Breaks, `check_failure`, `check_failure_event`, `check_lesson`, `MAX_FAILURE_SUMMARY_BYTES`, `MAX_FAILURE_FILES`, `MAX_EVENT_RESULT_BYTES`, `MAX_LESSON_TEXT_BYTES`, `MAX_LESSON_LINES`, `MAX_LESSON_PATHS`, `OWN_FAILURE_PREFIX`, `FAILURE_EVENTS` and `LESSON_STATES`. The last two are slices, so a further word breaks no caller that names their type.
- A list of failures or of lessons has 20, at most 200, and the tool shows at most 64 KiB. Rejected: the whole table.
- `reject-result <address> <task> <summary>` records a failure of the kind `rejected` by `person`. It works on a task that is not finished too, does not reopen the task, and records again each time it is run. Rejected: refusing an unfinished task.

Lessons at a claim:

- A lesson is shown only if a line in the file that `HARBORMASTER_LESSONS` names has it exactly. `approve-lesson <address> <id>` prints the line and a person adds it. No request approves. Without the setting no lesson is shown.
- `harbormaster-mcp` shows the first 3 of a repo, in the order of the file, in `lessons` of the claim's reply, with `about` and `shown`. Rejected: all of them.
- `show_lessons` counts a lesson as shown, so anyone can raise that count. Nothing decides by it. Rejected: a count that only some callers can raise, which needs a login.
- Whoever can write the file or its directory can approve. The server refuses a file that everyone may write, on Linux and macOS. It does not look at a group's right or the directory, and on Windows it checks none of this.
- In the `harbormaster` library: `lessons::read`, `lessons::Approval`, `lessons::MAX_BYTES`, `Server::with_lessons_file`; in `WriterQueue` `insert_failure`, `insert_failure_event`, `insert_lesson` and `count_lesson_shown`; in `backup::Error` `FailureCount`, `FailureEventCount` and `LessonCount`.

## Breaks

Whoever has their own `Store` in Rust must add `insert_failure`, `get_failure`,
`list_failures`, `list_recent_failures`, `insert_failure_event`, `get_failure_event`,
`list_failure_events`, `insert_lesson`, `get_lesson`, `list_lessons`, `list_lessons_for`,
`count_lesson_shown` and `count_lesson_failed_after`.

## Rejected

- A table for the files of a failure: the brief fixes three tables, and a JSON array
  keeps the files with their failure and makes a restore one write.
- Storing file contents: the database is for coordination and backups, not for large
  blobs. Only names, hashes and sizes are kept.
- Changing or deleting a failure, or rewriting an event: the record is what happened,
  so the store has no call for it.
- Letting a lesson exceed five lines or 1,000 bytes: a lesson is read often and must stay
  short enough to show beside work.
- A separate schema number for each table: they are one feature, and a database at 7
  must be refused whole by an older server.
- Events without a key: a writer that repeats a call would store the event twice.
- `serde_json` in `crewlog` for the two array columns: a new direct dependency, which
  needs the owner's yes, although `turso` already brings it into the build.
- Names as in ADR 0060 for `author`, and free text for `task`: a worker that can claim
  and fail a task could then not record why.
- Accepting a failure for a task that is not there: a mistyped id would pass unnoticed.
- The name of the test only in the `result` of a `proof` event: a lesson could not name
  the test before it is proved, and adding a column after a release takes another schema
  number.
- A call that overwrites a lesson's state and counts: two callers at once would lose a
  count.

## Consequences

- `0.2.0-alpha.2`, `0.2.0-alpha.3` and every other build that reads the schema number and knows only
  a lower one refuse an upgraded database, with
  the message of ADR 0059, and a backup file with schema 7. `0.1.0-alpha.1`,
  `0.1.0-rc.1` and `0.2.0-alpha.1` do not read the schema number: they still serve an
  upgraded database, and must not be started on it.
- Until later parts follow, only a program that uses `crewlog`, a backup file or a
  restore can add or read failures, events and lessons; the server and MCP tools have no
  request for them yet.
- The names of the three tables and their columns, the three backup line types, the
  five event words, the three lesson states and schema number 7 cannot change after a
  release without breaking databases or backup files.
- A limit can be raised later, but older programs then refuse a backup that uses the extra
  room. A lowered one would make existing backups unreadable.
  A new state or event word needs no new table, but a build without it refuses a backup
  that has it.
- The arrival time at the server, as `received_at` of notes, is open: nothing sends these
  records over the wire yet, and no column holds it. It is to be decided with the server
  request, before schema 7 is released.
- Characters that turn the direction of text (U+202A to U+202E, U+2066 to U+2069) are
  accepted, so a terminal may show such text in another order.
- A count that is sent again after a lost reply is counted twice. No call changes a
  lesson's state yet.
- Reading the lessons of one repo reads them all.

Revisit: when a server request records failures, decide on the arrival time before
schema 7 is released, and add a list of lessons by repo; when lessons are shown and
tracked, add a call for the state. The arrival time would add a stored column, and so
would anything else that the request or the tracking needs to keep.

Edit (2026-12-31): [ADR 9013](9013-the-server-writes-failure-records.md) has the store
record a failed finish and a claim that ran out. The `ts` of such a record is the server's
own time, so it needs no arrival time and no column is added. The arrival time stays open
for failures that a client sends, and is still to be decided before schema 7 is released.

Edit (2026-12-31): the arrival time is decided by [ADR 9008](9008-report-and-read-failures-over-the-wire.md):
the server sets `ts` of a failure that a client sends to its own time, so no column is added.

Edit (2026-12-31): events and lessons can be sent too ([ADR 9010](9010-send-failure-events-and-lessons.md)),
with the server's time for an event, and the lessons of one repo have a list of their own.

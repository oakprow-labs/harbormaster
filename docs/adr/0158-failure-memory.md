# 158. Failure memory: failures, their events and lessons, with schema number 7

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
- `lessons(id, failure, repo, paths, text, state, times_shown, times_failed_after)` holds
  a lesson learned from a failure. `paths` is a JSON array of path strings. `state` is
  `new`, `active` or `parked`, and `new` for a new lesson.
- The writer chooses each `id`, the key of its table, so that a record sent again after a
  lost reply is stored once. Another record with the id is refused as `already_exists`.
  For a lesson the state and the counts are not compared, since they may have moved.
- An insert refuses an event or a lesson of a failure that is not there, and a failure
  whose `parent` is not there, as `no_such_failure`, in the statement that writes. A
  failure cannot be its own parent. A restore takes such records, so that a board with a
  row removed by hand can still be restored.
- Every field has a limit, in bytes: ids, `task`, file names and paths 1,024; `summary`
  and `result` 1,024; `kind`, `author`, `repo`, `start_commit`, `fingerprint` and file
  hashes 200; a lesson's `text` 1,000 and 5 lines. A failure names at most 32 files and a
  lesson at most 32 paths. `kind`, `author`, `repo`, `start_commit` and `fingerprint` are
  names as in [ADR 0060](0060-refusal-codes-and-portable-text.md). Other text has no
  control character or line end but line feed and tab. `start_commit`, `fingerprint` and
  `result` may be empty; nothing else may. A size, a count and `claim_version` are 0 or
  more. A restore and a backup file are checked in the same way.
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
- A call that overwrites a lesson's state and counts: two callers at once would lose a
  count.
- The server's arrival time, as `received_at` of notes: nothing sends these records over
  the wire yet. Adding it after a release takes another schema number.

## Consequences

- `0.2.0-alpha.2` and every build that knows schema 6 refuse an upgraded database, with
  the message of ADR 0059, and a backup file with schema 7. `0.1.0-alpha.1`,
  `0.1.0-rc.1` and `0.2.0-alpha.1` do not read the schema number: they still serve an
  upgraded database, and must not be started on it.
- Until later parts follow, only a program that uses `crewlog`, a backup file or a
  restore can add or read failures, events and lessons; the server and MCP tools have no
  request for them yet.
- The names of the three tables and their columns, the three backup line types, the
  five event words, the three lesson states and schema number 7 cannot change after a
  release without breaking databases or backup files.
- A limit can be raised later, but a lowered one would make existing backups unreadable.
  A new state or event word needs no new table, but a build without it refuses a backup
  that has it.
- A count that is sent again after a lost reply is counted twice. No call changes a
  lesson's state yet.
- Reading the lessons of one repo reads them all.

Revisit: when a server request records failures, decide on the arrival time before
schema 7 is released, and add a list of lessons by repo; when lessons are shown and
tracked, add a call for the state. Only the arrival time would add a stored column.

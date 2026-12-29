# 158. Failure memory: failures, their events and lessons, with schema number 7

Status: proposed, 2026-12-29.

## Context

harbormaster keeps tasks, notes and how a task ended, but not why work failed or what
was learned from it. A failure record has to stay as it was when it happened. Its
history is a list of later events, and a lesson can be shown to later work and watched
after it is shown.

## Decision

- Schema number 7 adds three tables, in both Turso and Postgres. An older database
  upgrades with every row it has kept. An older server refuses a database at number 7
  through the rule of [ADR 0059](0059-schema-number.md).
- `failures(id, task, claim_version, kind, who, time, start_commit, fingerprint,
  summary, files, parent)` holds one row per failure. `id` is the key. `files` is a JSON
  array of `{name, hash, size}` objects; the file contents stay outside the database.
  `summary` is at most 1,024 bytes and a failure names at most 32 files. A failure is
  never changed or deleted; inserting an id that is already there changes nothing.
- `failure_events(failure, time, what, by, result)` holds what happened later to a
  failure. `what` is one of `replayed`, `rerun`, `solved`, `proof` or `parked`. Events
  are only added. The table has no key of its own: two identical events at one moment
  are kept as two rows.
- `lessons(id, failure, repository, paths, text, state, times_shown,
  times_failed_after)` holds a lesson learned from a failure. `id` is the key. `paths` is
  a JSON array of path strings. `text` is at most 5 lines and 1,000 bytes. Inserting an
  id that is already there changes nothing.
- A file size or a count of a lesson is 0 or more.
- Text that contains U+0000 and records that break these limits are refused as
  `Error::Refused` with the code `invalid`, and nothing is written.
- `Store` has `insert_failure`, `get_failure`, `list_failures`,
  `insert_failure_event`, `list_failure_events`, `insert_lesson`, `get_lesson` and
  `list_lessons`, in both backends and through `Db`. `Failure`, `FailureFile`,
  `FailureEvent` and `Lesson` are the public types.
- A `Snapshot` carries `failures`, `failure_events` and `lessons` in a fixed order.
  `restore` keeps them and refuses a board that has them in a database that is not
  empty. A backup file writes one line type for each table: `failure`,
  `failure_event` and `lesson`. Its last line counts all three. Files with a schema
  below 7 may not have those lines and are still read without them.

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

## Consequences

- Programs built before this change refuse a database after it upgrades, with the
  message of ADR 0059.
- Until later parts follow, only a program that uses `crewlog`, a backup file or a
  restore can add or read failures, events and lessons; the server and MCP tools have no
  request for them yet.
- The names of the three tables and their columns, the three backup line types, the
  five event words and schema number 7 cannot change after a release without breaking
  databases or backup files.
- A lesson's `state`, `times_shown` and `times_failed_after` are stored and carried by
  backup and restore, but no store call changes them yet.

Revisit: when a server request records failures, or when lessons are shown and tracked,
add the store calls for those transitions without changing these tables.

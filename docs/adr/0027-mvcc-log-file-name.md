# 0027. The MVCC log file name, and what a checkpoint does to it

Status: accepted, 2026-12-21 (pre-0.1.0 review finding, confirmed by a second reader)

## Context
The README's upgrade advice said to check the `-log` file next to an MVCC database. turso 0.9.0-pre.10 names the log `<path with its extension replaced by .db-log>` (read in turso's `storage/journal_mode.rs`, `db_path.with_extension("db-log")`), while the WAL is `<path>-wal`. A database at `crew.sqlite` therefore has its log at `crew.db-log`, so the advice pointed at a file that does not exist. Our own test cleanup removed `<path>-log`, which never existed, and left real log files behind. It was also untested that a checkpoint empties the MVCC log.

## Decision
- The README names the real file and gives the rule.
- `tests/mvcc.rs` checks that the log is `<stem>.db-log` and that `checkpoint()` leaves it empty with the data intact (both pass on pre.10).
- Test cleanup removes the real name.
- `open_mvcc` documents that two MVCC databases in one directory must not share a file stem.

## Rejected
- Refusing, in `open_mvcc`, a path whose `.db-log` is used by another database: it needs a way to know which database owns a log, and turso's own name rule may change before 1.0. Documenting it is enough for an alpha.
- Passing our own log path to turso: turso does not take one.

Revisit: if turso adds an option for the log path, or changes the rule, take the name from turso instead of repeating it in tests; the change is the test helper and the README sentence.

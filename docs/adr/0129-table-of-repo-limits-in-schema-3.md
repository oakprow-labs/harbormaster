# 129. Schema number 3 adds the table of repo limits, and backup files carry it

Status: proposed, 2026-12-26. Updates [ADR 0063](0063-backup-file.md).

## Context

A repo is to get a limit on how many of its tasks are claimed at once. This step adds where the limit is kept. The rule itself, and ADR 0066 which records it, come in the next change.

## Decision

- A new table, `repo_limits (repo, max_claims)`, on Turso and Postgres. No row is no limit.
- It is schema number 3 ([ADR 0059](0059-schema-number.md)). The step is one statement that is safe to repeat.
- Snapshot and restore carry the limits. A database that has only limits is not empty.
- In a backup file, a `repo_limit` line for each limit follows the notes, and `end` counts them in `repo_limits`. The format stays 1 and `schema` is 3. Files with schema 2 are still read; one with a `repo_limit` line is refused. A limit below 0 is refused.

## Rejected

The author's own alternatives:

- Keeping schema number 2: `0.2.0-alpha.2` would open the database and ignore the limits.
- Leaving the limits out of the backup file: a restored board would lose them without a sign.
- A new backup format number: the new line and count need only the new schema number, by which older versions already refuse the file.

## Consequences

- `0.2.0-alpha.2` refuses an upgraded database and every backup file written from then on. `0.1.0-alpha.1` and `0.2.0-alpha.1` do not read the number, so they still open the database.
- Nothing enforces a limit yet.
- `Store::restore` does not check the limits of a `Snapshot` made in Rust. Only the reader of backup files refuses one below 0.

Revisit: the names `RepoLimit` and `Snapshot::repo_limits` can change freely until the first release that has them; after it, a change breaks callers.

Edit (2026-12-26): `Store::restore` now refuses a limit below 0 in a `Snapshot` made in Rust too ([ADR 0066](0066-a-repo-can-limit-its-claims.md)).

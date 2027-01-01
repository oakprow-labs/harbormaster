# 9012. A backup and a restore go row by row

Status: proposed, 2026-12-31. Changes how [ADR 0063](0063-backup-file.md) reads and writes a board; the file is the same.

## Context
The server, `harbormaster backup` and `harbormaster restore` each held the whole board in memory, a restore several times. ADR 0063 named reading the rows in parts as the way out if boards outgrow memory.

Two things must stay: a backup is one moment of the board while others write, so all of it is read in one transaction, and a restore is all or nothing. And an open transaction is not free. On Turso it holds up checkpoints and one of the few threads for searches and backups ([ADR 0089](0089-long-reads-on-their-own-threads.md)); on Postgres it holds one of the store's 8 connections. So it must not last as long as a client takes to read.

## Decision
**Backup**
- `Store::snapshot_rows(take)` reads the board in one transaction and gives each row to `take`, in the order of the file.
- The server writes these rows to a temporary file and ends the transaction. Then it sends the file, however slow the client is. An error of the database or of the disk is still one error line in place of the file.
- The temporary file can be read only by its owner. On Unix it loses its name as soon as it is open, and on Windows it goes away when it is closed. A kill on Unix between the opening and the loss of the name can leave an empty file. It is in the system's directory for temporary files (`TMPDIR` on Unix), where Turso already puts the notes of a large board while it sorts them.
- The rows are written where a slow disk holds up nobody: on Turso on the thread that reads them, and on Postgres 16 at a time on threads of the store's own.
- If the system gives no thread, the rows are written, and the file is sent, where that was asked for, as a long read does ([ADR 0089](0089-long-reads-on-their-own-threads.md)).
- A backup fails and names the task if somebody set a task to `waiting` by hand, as no restore takes such a file. Rejected: a backup that looks good until it is needed.
- The links are read apart from the tasks, and each task gets its own by its id as it comes. They are all in memory meanwhile, but they are only ids.

**Restore**
- `Store::restore_rows(rows, now)` reads its rows three times: to check them before anything is made in the database, to write them, and to compare them with what the database returns. The last two are inside the one transaction. An error or another row at any time keeps nothing.
- `harbormaster restore` reads the file once more before that, as it always did, to refuse a bad one before it opens the database. Each time the counts and the checksum are checked again, so a file that is changed meanwhile is refused.
- The comparison needs the rows in the order of a board, which a file from `backup` has, except perhaps one from a Postgres database that is not in UTF-8. A file in another order, and one that can be read only once, such as a pipe, is held in memory as before.

`snapshot` and `restore` with a whole `Snapshot` stay.

## Breaks
- In Rust, an implementation of `Store` outside this repository must add `snapshot_rows` and `restore_rows`. New in `crewlog`: `SnapshotRow` and `RestoreRows`. New in `harbormaster::backup`: `Reader`, `Writer`, `Summary` and `Counts`.
- The server needs room for one backup in its directory for temporary files, for each backup that is being sent.

## Rejected
- Sending each row as it is read, through a channel: tried. Eight clients that asked for a backup and read nothing took every connection to Postgres, so every read of the server failed; on Turso no checkpoint succeeded while they were there. If the system gives no thread, nobody empties the channel.
- That, with a limit on how long a client may take: a slow link could then never get a large backup.
- Reading the board in parts with a transaction for each: no longer one moment.
- Comparing a sum over the rows of a restore instead of the rows, which any order of the file would allow: it is weaker, and needs its own list of every column.
- Joining the tasks with their links in one query: the database then reads and sorts a brief once for each blocker. With 600 tasks of 100 blockers and a 32 KB brief each, a backup on Turso took 6.7 s in a debug build, and 0.6 s now.
- Going through the tasks and the sorted links side by side: tried. A Postgres database in another encoding, such as WIN1251, sorts ids by its own bytes, and tasks lost their links without an error.
- `spawn_blocking` for the writing: it panics if the system gives no thread.
- Reading each row back straight after its insert: twice the statements, and it does not see what a later row does to it.
- A temporary file beside the database: with Postgres there is no such place.

## Consequences
- Peak memory with 20,000 tasks and 100,000 notes of 1 KB, a file of 120 MB (debug build, Linux, one run each):

| | Before | After |
|---|---|---|
| server, Postgres | 184 MB | 36 MB |
| server, Turso | 206 MB | 87 MB |
| server, Turso with `?mvcc` | 202 MB | 87 MB |
| `harbormaster backup` | 173 MB | 35 MB |
| `harbormaster restore`, Postgres | 433 MB | 42 MB |
| `harbormaster restore`, Turso | 649 MB | 401 MB |
| `harbormaster restore`, Turso with `?mvcc` | 911 MB | 649 MB |

- Turso itself keeps the rows of an open write transaction in memory, so a restore into it still grows with the board. The ids of a file are in memory while it is read, to find a repeated one.
- A backup takes as long as before in all. Its first byte comes later, after 2.6 s instead of 0.4 s on Postgres and after 3.5 s instead of 1.5 s on Turso, and the transaction is open for that time. `harbormaster backup` gives up after 60 seconds without a byte, so in time a much larger board or a very slow disk needs more than that.
- A restore reads the file twice more: into Postgres it took 7.5 s instead of 4.5 s, into Turso 26 s instead of 22 s.
- Ten clients that asked for a task or wrote a note while one or three backups ran waited as long as before: at the 95th percentile up to 20 ms on Turso and 1.4 ms on Postgres, 29 ms at worst.
- Where the directory for temporary files is in memory (tmpfs), the backup is too, until the client has it. `TMPDIR` can name another one.

Tests: `crewlog/tests/board_rows.rs` on Turso, MVCC and Postgres, with a source that fails or changes at each reading; `crewlog/tests/snapshot.rs` during writes and `crewlog/tests/restore.rs` for a row that comes while a restore waits; `harbormaster/tests/backup_stream.rs`; and in `harbormaster/tests/commands.rs` clients that read nothing, an error at the last row, a missing temporary directory, a pipe and rows in another order. The tests measure no memory. No test covers that a Turso read is not tried again once rows were given out: a second try would write them twice.

Revisit: a sign of life before the first line, if a backup comes near 60 seconds. It changes what the client accepts, not the file.

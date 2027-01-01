# 0063. Backup and restore

Status: proposed, 2026-12-23.

## Context
A running Turso database cannot be copied safely, and what `pg_dump` writes cannot go into Turso. The board needs one backup that both databases can give and take.

## Decision

### The commands
| Command | What it does |
|---|---|
| `harbormaster backup <127.0.0.1:port> <new-file>` | asks the running server for the board and writes it to a file |
| `harbormaster restore <file> <database-url>` | puts the board in an empty database, all of it or nothing |

They exit 0 if they did it, 1 if they refused or failed, 2 for a wrong command line. Starting the server is unchanged.

### Reading the board
`Store::snapshot()` returns a `Snapshot` with every task and note and every column, briefs included. It reads both tables in one transaction, so all rows are from one moment. On Postgres the transaction is `REPEATABLE READ, READ ONLY`; at the default level each statement sees its own moment. The rows are held in memory and the transaction is over before the call returns, so slow sending cannot hold up a checkpoint. The order is the same on both databases.

It reads the schema number in the same transaction and refuses a database that has another number than it knows. A server that lost its lock can still read a database that a newer version has upgraded (ADR 0059), and its backup would leave out the new columns.

`schema_version` itself is not in the snapshot: it describes the database, not the board.

### The request
`{"op":"backup"}`, with no fields. The reply is the file itself, line by line. It is the only reply with more than one line. An error is one `{"error": ...}` line in its place.

### The file, format 1
UTF-8 text, one JSON object per line, each line ending in a newline. With most columns left out here:

```
{"backup":{"format":1,"schema":2,"made_by":"0.2.0-alpha.2","taken_at":1767000000}}
{"task":{"id":"docs","title":"write the guide","state":"open", ...}}
{"note":{"id":"n7","ts":1766999000,"author":"bob", ...}}
{"end":{"tasks":1,"notes":1,"checksum":"5b1e07c2d94a6f38"}}
```

- Every column is written under its own name, `null` when empty.
- `schema` is the schema number of the board (ADR 0059).
- The checksum is 64-bit FNV-1a over every byte before the last line. Its purpose is to notice an accident; anyone who edits the file on purpose can work out a new one.

Each of these is refused with its own message: a file that is not a backup, another format number, a schema number this version does not know, a file cut at any byte, CRLF line endings, an unknown field or kind of line, a repeated id, wrong counts, a wrong checksum, and anything after the end. A changed byte that still gives a valid line is found by the checksum.

A `version` above 2^53, and a `taken_at` that would give such a version in a restore, are refused too. They need a badly wrong clock or a hand-made file, and close to the end of the 64-bit numbers a task could not be claimed again. The limit has a hard edge: a board that is restored or claimed past it works on, but `backup` refuses it with "`version` is too high". A version made from a clock that is right gets there after the year 280000.

Schema numbers from 2 up to the version's own are read. No version wrote a backup of number 1 or lower. A column that is added later is optional when read, so files from before it keep working.

### Writing it to disk
The command writes `<new-file>.partial`, which only its owner can read (on Unix; on Windows the directory decides). It syncs the file, reads it back, checks it, and then gives it its name. So a file with that name is a whole backup, wherever the command was stopped. An existing file is not overwritten, nor one that comes while the backup runs: the name is given with a hard link, which fails if it is taken. A file system without hard links gets a rename, straight after another look. There, a file that comes in that instant would be lost. After an error the `.partial` file is removed; after a kill it stays, and the next backup to that name says so. If only the sync of the directory fails, the command exits 1 and says that the file is whole: it is there, but a power loss could still remove it. A new Turso file gets its name in the same way.

### Putting it back
- The whole file is checked before the database is opened.
- A database with a task or a note is refused and not changed, not even upgraded to a newer schema.
- On Postgres a restore takes the server's lock (ADR 0058), and on Turso the file is locked, so it refuses while a server runs on the database.
- **A new Turso file is built under another name**, `board.db` in the directory `<path>.restoring`, which only its owner can open (on Unix). It gets its own name when it is whole, checkpointed and on disk, in the way a backup gets its name. Turso cannot always open an MVCC file that it was killed while making. A restore that is killed leaves the directory, and the next one clears it. Two restores into one path cannot share it: the second is refused. A file in it is the lock, and a restore checks that the file it locked is still the one with that name. On Windows it can only check that there is one, so of three restores at the same moment two could in theory share the directory.
- A Turso database that exists and is empty is filled in place. A file of 0 bytes is not a database yet and is refused.
- A new Turso file beside a `-wal` or `.db-log` file is refused: these are from an older database, and Turso could read its changes into the new one.
- All rows are written in one transaction, read back and compared before it is committed. A restore that is killed leaves an empty database or none, or a whole one if the kill came after the commit. It never leaves a part, and it can be run again.

### Claims from before a restore
After the backup was taken, the server may have given out higher versions of the tasks. If the restore brought back the old ones, it would give the same numbers out again, and a session that still works on an old claim could write under a new claim of the same name.

So a restore changes one field. The version of every task that is not `done` or `failed` becomes the time of the restore in milliseconds, or one more than it was if that is higher. The time is the later of this machine's clock and the backup's `taken_at`. Every earlier holder is then refused, with the limit named below, and claims go on from the new number. Owner, state and lease stay. A task that was claimed can be taken over when its lease ends, or freed by its owner's name with the new version, as after a crash.

All other fields come back exactly as they were.

**The limit: one file restored twice.** A holder from the first restore is refused after the second only if the second gives higher numbers. It does not in two cases:

- Both restores are in the same second.
- This machine's clock is behind the times in the file in both, so both count from the file. These times are `taken_at` and, in a board that was restored before, the versions. `restore` then prints a warning before it does its work.

A session that was left running since the first restore could then write under a claim of the same task by the same owner's name. Stopping every session before a restore, as the runbook says, prevents it.

### A raised version is not a count
The dashboard ([ADR 0079](0079-dashboard-page.md)) reads the version as how often a task was claimed or released. From 10^12 on it is a time in milliseconds, which no count reaches. The page then says "not known" for the number and gives no "passed around" badge. That holds for every task that was unfinished in a restore, for good: later claims do not bring the count back. The server and the MCP tools never read it as a count.

10^12 milliseconds is September 2001. Only a restore for which both clocks are earlier than that gives versions that look like counts.

### No column is forgotten
One test puts a value in every column the database really has and looks for it in the snapshot. Another compares the fields of `Task` and `Note` with the keys in the file.

## Breaks
- In Rust, an implementation of `Store` outside this repository must add `snapshot` and `restore`. New in `crewlog`: `Snapshot`, `Task::new`, `SCHEMA_NUMBER`, and the refusal code `not_empty`. New in `harbormaster`: the module `backup` with `lines`, `read`, `Backup` and `Error`.
- `version` can now jump. Its rule, that it only ever rises, is unchanged.
- No table and no earlier request changes.

## Rejected
- A format of its own for each database: a board could then never move from Turso to Postgres.
- Copying the database file: it does not work across databases, and is not safe while a server writes.
- `list_tasks` and a note search as the source: they leave out briefs and read two moments.
- Skipping unknown fields: a newer backup would lose data without a word.
- A file without the schema number: a later version could give an old column a new meaning, and this one would not notice.
- A cryptographic hash: a new dependency, and without a key it does not stop tampering either.
- A path in the request: any program that reaches the port could make the server write files.
- Restoring the versions exactly: an old holder could write again, as above. Raising them by a fixed amount fails when one file is restored twice.
- Refusing a restore while this machine's clock is behind the file: it would block a repair for a clock that may be wrong on the lost machine. Revisit: a random part in the raised version would close the gap without a clock; the file would not change.
- Ending every claim in a restore: it loses who held a task, and the raised version already stops the holder.
- A column of its own that counts the claims: a new schema number for a hint on one page.
- Showing the raised version as a count: every unfinished task would look passed around, and every open one would stand under Stuck.
- Restoring into a board that has rows: ids can clash, and a half-merged board is hard to undo.
- Making a new Turso file in place: of 200 restores into MVCC that were killed in their first 60 ms, 39 left files that the next restore could not open.
- Refusing what such a kill leaves, with a message that says what to remove: it would be one more step by hand, in the middle of a repair.
- A command that only checks a file: `backup` has already checked it, and a restore into `turso://:memory:` tests everything.
- Using `harbormaster-client` in the command: that crate's tests need this one, and the command sends one line. Revisit when connections need a token.

## Consequences
- The whole board is in memory while it is read, and several times while it is restored. A board of 100,000 notes of 1 KB (110 MB) took the server to 180 MiB, `backup` to 140 MiB and `restore` to 600 MiB (debug build, 2026-12-23).
- Anyone who can read the file, or reach the server's port, can read every note and brief.
- Work done after the backup is gone. A task that was made after it and is made again by hand starts at version 0, so stop every session before a restore.
- Text that Turso stored before ADR 0060, such as U+0000, is in the file and goes back into Turso. Postgres refuses that board and names the row.
- If a finished task can ever be opened again, its version has to rise in a restore too.
- After a restore the dashboard cannot tell that an unfinished task was passed around.

Tests: `crewlog/tests/snapshot.rs` and `restore.rs` on Turso, MVCC and Postgres; `harbormaster/tests/backup.rs` for the file; `harbormaster/tests/commands.rs` for the programs, killed at random moments; `dashboard/tests/page.rs` for the page of a restored board.

Sources: [PostgreSQL, transaction isolation](https://www.postgresql.org/docs/18/transaction-iso.html), [FNV](http://www.isthe.com/chongo/tech/comp/fnv/).

Revisit:
- Read the rows in parts, if boards outgrow memory. The file does not change.
- Give the claims a counter of their own, if restored boards need the "passed around" badge. It is a new column and a new schema number; files from before it can still be read.

Edit (2026-12-24): a new `?mvcc` file is now made under `board.db.unfinished.*` in `<path>.restoring` first ([ADR 0084](0084-new-mvcc-database-under-another-name.md)), and the next restore clears those files too. That step needs a hard link and has no rename in its place, so on a file system without hard links `restore` into a new `?mvcc` file fails. A plain Turso file still gets the rename.

Edit (2026-12-24): a board also has the limits of its repos, with schema number 3 ([ADR 0066](0066-a-repo-can-limit-its-claims.md)). They are `repo_limit` lines after the notes, in byte order of the repo, and `end` counts them as `repo_limits`. Files with schema 2 have neither and are still read; one with a `repo_limit` line is refused. `0.2.0-alpha.2` refuses a file with schema 3. A database that has only limits is not empty, so nothing is restored into it.

Edit (2026-12-24): the version also rises when a task is assigned ([ADR 0065](0065-a-task-for-someone-is-kept-for-them.md)). So the dashboard now reads it as how often a task was changed, not how often it was claimed or released. For a raised version it still says "not known".

Edit (2026-12-24): a board also has the links between its tasks, with schema number 4 ([ADR 0067](0067-a-task-can-wait-for-other-tasks.md)). In the file each task line has `blocked_by`, the ids of the tasks it waits for. Files with schema 2 and 3 do not have it and are still read; one that names a blocker is refused. `0.2.0-alpha.2` refuses a file with schema 4. A database that has only links is not empty, so nothing is restored into it. A link of a task whose row was deleted by hand has no line, so it is not in the file.

Edit (2026-12-25): with schema number 5 a task can be `cancelled` ([ADR 0068](0068-a-task-can-be-cancelled.md)). The file has no new kind of line for it: the word is in the `state` of a task line. A build that does not know number 5, `0.2.0-alpha.2` among them, refuses a file with schema 5.

Edit (2026-12-25): a restore now raises the version of every task that is not `done`, because a `failed` task can be reopened and claimed again ([ADR 0068](0068-a-task-can-be-cancelled.md)). With schema number 6 the file also has a `task_end` line for each record of an ended task, after the `repo_limit` lines, and `end` counts them as `task_ends`. Files with an older schema have none and are still read; one with such a line is refused. A database that has only records is not empty.

Edit (2026-12-29): where the path is a link that leads to a database, or to where one is to be, `<path>` in `<path>.restoring` is the place the link leads to, so the directory and its lock lie beside the database and not beside the link.

Edit (2026-12-29): with schema number 7 a board also has its failure memory ([ADR 0164](0164-failure-memory.md)). The file has `failure`, `failure_event` and `lesson` lines after the `task_end` lines, and `end` counts them as `failures`, `failure_events` and `lessons`. Files with an older schema have none and are still read; one with such a line is refused, and so is a line over a limit of ADR 0164 or a repeated id. A database that has only such records is not empty. `backup` and `restore` say how many of each they carried.

Edit (2026-12-30): `restore` refuses a Turso URL that has no path or names a directory, and a `<path>.restoring` that is a link or a file, before it clears anything. Until now it could delete files called `board.db` and the like in a directory that no restore had made: `.restoring` in the current directory for `turso://`, or the place that the link led to. Nor does it open a `lock` there that is a link, and it no longer empties the lock file that it opens: until now a link of that name emptied the file it led to.

Edit (2026-12-31): a backup and a restore no longer hold the whole board in memory ([ADR 0197](0197-a-backup-and-a-restore-go-row-by-row.md)). The server reads the board in one transaction into a temporary file and then sends that, so slow sending still holds up nothing. A restore reads its file several times and compares row by row. The file is the same, byte for byte. The memory under Consequences is that of the old code.

Edit (2027-01-01): reading a file now also refuses a task whose state is `waiting`. No call stores that state ([ADR 0067](0067-a-task-can-wait-for-other-tasks.md)), but somebody who changes the database by hand can. Until now `backup` said that it had backed up such a board, and only the restore refused the file. Now `backup` names the task and leaves no file, so the row can be put right (`open`) while the board is still there.

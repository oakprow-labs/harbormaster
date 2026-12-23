# 0063. The backup file

Status: proposed, 2026-12-22.

## Context
A running Turso database cannot be copied safely, and what `pg_dump` writes cannot go into Turso. The board needs one backup that both databases can give and take. This decision covers reading the board and the file. The request and the commands come later.

## Decision

### Reading the board
`Store::snapshot()` returns a `Snapshot` with every task and note and every column, briefs included. It reads both tables in one transaction, so all rows are from one moment. On Postgres the transaction is `REPEATABLE READ, READ ONLY`; at the default level each statement sees its own moment. The rows are held in memory and the transaction is over before the call returns, so slow sending cannot hold up a checkpoint. The order is the same on both databases.

`schema_version` is left out: it describes the database, not the board.

### The file, format 1
UTF-8 text, one JSON object per line, each line ending in a newline. With most columns left out here:

```
{"backup":{"format":1,"made_by":"0.2.0-alpha.2","taken_at":1767000000}}
{"task":{"id":"docs","title":"write the guide","state":"open", ...}}
{"note":{"id":"n7","ts":1766999000,"author":"bob", ...}}
{"end":{"tasks":1,"notes":1,"checksum":"5b1e07c2d94a6f38"}}
```

- Every column is written under its own name, `null` when empty.
- The checksum is 64-bit FNV-1a over every byte before the last line. Its purpose is to notice an accident; anyone who edits the file on purpose can work out a new one.
- `harbormaster::backup::lines` gives the lines one by one; `backup::read` checks a whole file and returns the board only if every check passes.

Each of these is refused with its own message: a file that is not a backup, another format number, a file cut at any byte, CRLF line endings, an unknown field or kind of line, a repeated id, wrong counts, a wrong checksum, and anything after the end. A changed byte that still gives a valid line is found by the checksum.

A column that is added later is optional when read, so older files keep working. An older harbormaster refuses a file with a column it does not know, and says which version made it.

### No column is forgotten
One test puts a value in every column the database really has and looks for it in the snapshot. Another compares the fields of `Task` and `Note` with the keys in the file. A new column that is left out fails one of them.

## Breaks
In Rust, an implementation of `Store` outside this repository must add `snapshot`. `Task::new` and `Snapshot` are new. No request and no table changes.

## Rejected
- A format of its own for each database: a board could then never move from Turso to Postgres.
- Copying the database file: it does not work across databases, and is not safe while a server writes.
- `list_tasks` and a note search as the source: they leave out briefs and read two moments.
- Skipping unknown fields: a newer backup would lose data without a word.
- A cryptographic hash: a new dependency, and without a key it does not stop tampering either.

## Consequences
- The whole board is in memory while it is read and while a file is checked. The size at which that hurts has not been measured.
- Anyone who can read the file can read every note and brief.
- Text that only one database can store, such as U+0000 on Turso, is written to the file. Postgres will refuse it.

Tests: `crewlog/tests/snapshot.rs` on Turso, MVCC and Postgres; `harbormaster/tests/backup.rs` for the file.

Sources: [PostgreSQL, transaction isolation](https://www.postgresql.org/docs/18/transaction-iso.html), [FNV](http://www.isthe.com/chongo/tech/comp/fnv/).

Revisit: read the rows in parts, if boards outgrow memory. The file does not change.

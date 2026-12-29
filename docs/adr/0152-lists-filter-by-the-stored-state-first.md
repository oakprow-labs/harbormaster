# 152. Lists filter by the stored state first, and Turso reads links apart

Status: proposed, 2026-12-27. Updates ADR 0067 and 0151.

## Context

- `list_tasks` worked out `waiting` and the blockers' states for every row, and for one state it did so before filtering.
- On Turso 0.9.0-pre.10, reading `tasks` in id order was about 3 times slower than a plain read, and the subquery inside a `CASE` cost time also on rows that did not need it.
- On Turso, a subquery in `RETURNING` read every matching row (ADR 0151).

## Decision

- The condition of a list asks for the stored state first. `waits` is asked only of open tasks.
- A list of open, waiting or claimed tasks names the ended states in the words of `tasks_unfinished`.
- On Turso a list is one statement that gives the tasks and, as rows of their own, their links. `crewlog` sorts the tasks by the bytes of their ids, which is Turso's order, and sets `waiting` from the blockers' states. `repo >= ''` and `repo IS NULL` make Turso seek in the index.
- Postgres keeps its statement and its `ORDER BY`, with the new condition.
- Each subquery of `new_repo` has `LIMIT 1`.

## Rejected

- One statement for both databases, sorted in Rust: the order on Postgres follows the collation of the database.
- `ORDER BY +id` on the old statement: on Turso the full list still took about 1 s, and 2.7 s with MVCC.
- Two statements in a transaction: one statement is from one moment without it.
- `INDEXED BY tasks_unfinished`: the list would fail on a database without the index.
- Working out the blockers' states in Rust too: a list of one state does not read every blocker, so the rule would need a second form.
- A further index: none would help the cases that are still slow.

## Consequences

- Answers and their order are unchanged. The database is unchanged.
- The rule of `waiting` is written twice, in `links::waits` and in `links::assemble`. `tests/list_tasks.rs` holds them together.
- Turso sorts on the caller's thread.
- A list of all tasks, or of ended ones, still grows with the tasks.
- With a link on every one of 110,000 tasks, the full list takes 3.8 s on Turso and 8.8 s with MVCC (debug build).
- The full list on Postgres is unchanged within noise, and still about 20% slower than in `0.2.0-alpha.2`.
- On Turso, lists of open and of waiting tasks are slower than before where nearly every task is unfinished. With 20,000 unfinished tasks and no links, `waiting` went from 166 to 229 ms (MVCC 253 to 346) and `open` from 304 to 327 (MVCC 447 to 490). With each task waiting for the next, `waiting` went from 1441 to 1569 ms and `open` from 688 to 751.

Tests: `crewlog/tests/list_tasks.rs`, on Turso, MVCC and Postgres: every filter and `get_task` against a plain reading of the rows and links on random boards; lists of unfinished tasks on a small and on a big board of ended tasks with links; creates on a small and on a big board of unfinished tasks; the list of every task against a plain read, on Turso and MVCC; creates at once. `crewlog/tests/big_board.rs` has the calls of ADR 0151. The speed tests time the small and the big board in turns and compare the shortest times.

Sources: [SQLite, CROSS JOIN](https://sqlite.org/optoverview.html#crossjoin) and [partial indexes](https://sqlite.org/partialindex.html), whose form Turso takes; PostgreSQL, [collation](https://www.postgresql.org/docs/18/collation.html), [partial indexes](https://www.postgresql.org/docs/18/indexes-partial.html) and [transaction isolation](https://www.postgresql.org/docs/18/transaction-iso.html). What is said about Turso 0.9.0-pre.10 was measured for this change and ADR 0151.

Revisit: if full lists with very many links are too slow; `links::assemble` could work out the blockers' states from the rows it already has when the list has every task.

Revisit: if Turso reads in id order, or skips unused subqueries, as fast as without; the Turso statement can then go back to `links::select`.

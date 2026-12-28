# 151. An index of the unfinished tasks by repo

Status: proposed, 2026-12-27. Updates ADR 0059 and 0066.

## Context

- There was no index on `tasks` but the one of its primary key. A question that is answered by "there is no such unfinished task" read every task there had ever been.
- `create_task` asks two such questions for `new_repo` ([ADR 0066](0066-a-repo-can-limit-its-claims.md)). A claim in a repo with a limit counts the claims, and `list_repos` lists the repos, in the same way.
- On a board of 110,000 tasks, nearly all of them ended, a create took about 150 ms on Turso and 530 ms with MVCC, and 3 to 4 ms with the condition of `new_repo` left out.

## Decision

- `CREATE INDEX tasks_unfinished ON tasks (repo) WHERE state NOT IN ('done', 'failed', 'cancelled')`, on Turso and on Postgres. Ended tasks are not in it.
- `migrate` makes it whenever it is missing, after the numbered steps. **The schema number stays 6.** An index holds no rule that an older build would have to know: the database keeps it up to date for whoever writes. So a database from an earlier build of this version gets it at its next start, and that build still opens the database afterwards.
- A question that is to use it says `state NOT IN (...)` in the same words. Turso needs this. Postgres 16.2 used the index for the count of the claims without it, from `state = 'claimed'`; the words are there all the same, as the two share the form.
- "Another repo has one" is asked as two ranges, `repo < ?` and `repo > ?`, which Turso seeks in the index. With `<>` it scans the index. Measured on Turso 0.9.0-pre.10 with 100,000 unfinished tasks of one repo, a create without a repo took about 5 ms (6 ms with MVCC) with the ranges and 30 ms (500 ms) with `<>`. With 100,000 unfinished tasks without a repo, every create took about 5 ms (4 ms) with the ranges and 25 to 55 ms (400 ms) with `<>`. On the first board, a create in a new repo took about as long either way, as did one in the large repo on plain Turso; with MVCC the latter took 0.9 s with the ranges and 1.35 s with `<>`. On Postgres no difference worth naming was seen.
- On Turso, `list_repos` says `repo >= ''` and not `repo IS NOT NULL`: with the latter, Turso 0.9.0-pre.10 read the whole table.
- The answers are the same as before, and `new_repo` is still worked out by the one statement that makes the task.

## Rejected

- Another form of the question, without an index: it can stop early only when there is such a task. The first task of a new repo, and a board with nothing unfinished, would still read everything.
- Asking only when the client wants the answer: a change to `Store`, the server wants it for every create with a repo, and the claims and the list of repos would stay as they were.
- A table that counts the unfinished tasks of each repo: every change of a task would have to keep it, and an earlier build that writes would leave it wrong.
- A step with schema number 7: every earlier build of this version would refuse the database, for an index that does them no harm. Adding the statement to step 6 would not reach a database that has the number 6.
- An index of all tasks by `(repo, state)`: it grows with the ended tasks, and "another repo has one" would read their entries.

## Consequences

- On Turso a create still grows with the unfinished tasks. A subquery of its `RETURNING` reads every task that matches, not only the first. With 100,000 unfinished tasks of one repo, a create in that repo took about 0.2 s (0.9 s with MVCC) and one in a new repo about 40 ms (0.45 s). Postgres took under 6 ms.
- The first start after an upgrade builds the index. With 110,000 tasks this took about 0.13 s on Turso, 0.27 s with MVCC and under 0.03 s on Postgres. Writes wait meanwhile.
- On Postgres the role that runs `migrate` must own `tasks`, as for an upgrade, the one time the index is made. A store without `hold()` gets `Error::NotHeld` if a server holds the database at that time.
- This is the one case in which `migrate` changes a database that has the current number.
- Each change of a task's state also changes the index. On Postgres such an update can no longer be a heap-only one.
- Postgres picks the index from what it knows about the table. Right after a large load into a new database, before autovacuum has analyzed it, it can still read the whole table.
- `list_tasks` is also slower than in `0.2.0-alpha.2` on such a board, for another reason: it works out `waiting` for every row ([ADR 0067](0067-a-task-can-wait-for-other-tasks.md)). This change leaves it as it is.

Tests: `crewlog/tests/big_board.rs`, on Turso, MVCC and Postgres: the times of a create, a claim in a repo with a limit and the list of repos on a small and on a big board of ended tasks, also a create without a repo and a claim that a full repo refuses; a create without a repo beside many unfinished tasks of one repo; the answers over ends, reopens and new starts; a database with the number and without the index.

Sources: [PostgreSQL, partial indexes](https://www.postgresql.org/docs/18/indexes-partial.html), [heap-only tuples](https://www.postgresql.org/docs/18/storage-hot.html); [SQLite, partial indexes](https://sqlite.org/partialindex.html), whose form Turso takes.

Revisit: if the creates on a board with many unfinished tasks are too slow. `LIMIT 1` in each subquery of `new_repo` is the first thing to try: in one trial of the subqueries on their own in a `RETURNING`, on plain Turso, it took the slow ones from 233 ms and 38 ms to under 7 ms. It is not in this change and no test covers it.

Revisit: if the list of the states that have ended changes. The index then has to be dropped and made again under a new name, and the queries changed with it. Removing the index costs one `DROP INDEX` and the calls are slow again.

Edit (2026-12-27): each subquery of `new_repo` now has `LIMIT 1`, so on Turso a create no longer grows with the unfinished tasks, and `list_tasks` no longer works out `waiting` for every row. With 100,000 unfinished tasks of one repo a create in it took 3 ms (5 ms with MVCC) where it took 218 ms (889 ms). On Postgres nothing changed here: a create in a new repo beside one that holds nearly every unfinished task still reads them all, with or without `LIMIT 1`, because the planner takes the plain read of the table (2.4 ms for 40,000 tasks, 56 ms for 1,000,000). The first item of the consequences, the last one before the tests and the first "Revisit" are thereby done.

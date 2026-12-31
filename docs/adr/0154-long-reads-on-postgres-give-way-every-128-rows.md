# 154. Long reads on Postgres give way every 128 rows

Status: proposed, 2026-12-28. Adds to ADR 0089.

## Context

- In a load run with 110,000 tasks and 700,000 notes on Postgres, 95% of the small requests beside a long read took up to 383 ms, against 9 ms with none beside them. The limit is 200 ms. No data was wrong.
- The cause is the second one of [ADR 0089](0089-long-reads-on-their-own-threads.md): while one poll lasts, nobody may be looking at the network, although other workers are idle. That ADR fixed it for Turso and said that Postgres did not have it.
- `PgStore` had two such polls. sqlx's `fetch_all` goes on as long as rows have arrived, and Postgres sends faster than they are taken. Then all rows were made into tasks and notes at once. In a debug build a list of 110,000 tasks took up to about 225 ms for the first and 230 to 257 ms for the second.
- It does not happen with every list: it depends on which worker takes the request.

## Decision

- One private function, `read_all`, takes the rows of a query one by one, makes each into its task or note at once, and calls tokio's `yield_now` after every 128.
- `list_tasks`, `list_notes`, the search and every table of `snapshot` use it. Reads by id, `list_repos` and all writes are as they were.
- The snapshot is still one transaction, so it still shows one moment.

## Rejected

- More worker threads: with 1, 2 and 32 of them the longest wait stayed at 455 to 474 ms.
- A thread that wakes a worker every millisecond. In a trial the longest wait beside a list fell from 469 to 92 ms, and beside a backup to 4 ms, but it hides the fault and does nothing for a runtime with one thread.
- Giving way only while the rows are decoded: requests still waited up to 227 ms, for the fetch.
- Threads of the store's own, as on Turso: Postgres does the scan and the sort in its own process, and sqlx's connections need the tokio runtime (the author's own; not tried).
- A higher limit in the load run: it found a real fault.

## Consequences

- No public name, wire format, database or dependency changes. Answers and their order are the same.
- Small requests beside a long read, before and after, on the board above (debug build, 10 clients):

| Long read | Run | p95, ms | Worst, ms | Over 100 ms | The long read, s |
|---|---|---|---|---|---|
| list of all tasks | 1 | 211.5 → 0.4 | 460.8 → 3.7 | 110 → 0 | 1.39 → 1.40 |
| list of all tasks | 2 | 0.6 → 0.4 | 461.5 → 3.0 | 100 → 0 | 1.33 → 1.35 |
| backup | 1 | 0.4 → 0.4 | 1205.2 → 17.6 | 150 → 0 | 7.75 → 7.78 |

- The clients send the next request only after an answer, so a stall holds few requests and the p95 says less than the worst value.
- An earlier trial of the same code in a release build: beside a list the worst wait fell from 61 to 5 ms, beside a backup from 539 to 14 ms.
- `list_tasks` still puts the blockers with their tasks in one poll at the end, about 11 ms for 110,000 tasks in a debug build.
- 128 rows are no limit in time: rows with very long notes take longer.

Tests: `crewlog/tests/long_reads_pg.rs` counts the polls of each of these reads on 20,000 rows a table. The old code needed 4 for a list and 18 for a snapshot of 100,000 rows; the new code needs 160 and 798. It measures no times.

Revisit: if the last step of `list_tasks` holds others up on much bigger boards; `links::gather` could then run as the rows come. The change is private to `pg_store.rs` and cheap to undo.

Edit (2026-12-31): the server's backup reads its rows with `snapshot_rows` ([ADR 0197](0197-a-backup-and-a-restore-go-row-by-row.md)), which gives way after every 16, when it hands them on to be written to a file. `snapshot` still does after every 128.

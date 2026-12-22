# 0013. Fixes from the advisor review before 0.1.0-rc.1

Status: accepted, 2026-12-20. ADR 0052 (proposed) answers the `claim_task` question.

## Context
The review of the repo against SPEC.md and the plan (P11) found four things that did not meet the spec. Each was confirmed against the code and fixed with its test written first.

## Decision
- **The server checkpoints.** `main` never started the scheduled TRUNCATE checkpoint, so a server on a file database let its WAL grow without bound (ADR 0002). `Db::checkpoint_every` runs it for a connected database (a no-op on Postgres); `harbormaster` starts it every 60 seconds, or every `HARBORMASTER_CHECKPOINT_SECS`. A test starts the binary and watches the WAL empty.
- **Request lines are capped at 1 MiB** (`MAX_LINE_BYTES`, without the newline). A longer line gets one `line too long` error, is skipped to its newline, and the connection stays usable. Before, a client could make the server buffer a line without limit. Rejected: closing the connection, because a client can then not tell why.
- **A failed `accept` no longer ends the server.** It is logged and the loop goes on after 100 ms. This one has no test: provoking `accept` errors needs resource limits that the test setup cannot rely on.
- **Unknown URL options are an error.** `turso://x?foo` used to open a file called `x?foo`. Only `?mvcc` is known.
- **Two writers on one file are tested.** Two stores on one file, plain WAL and MVCC, race `claim_task` for 20 tasks: exactly one wins each time and none errors. The review suspected MVCC commit conflicts were not covered; the single-statement claim holds, so no change was needed beyond the test.

## Not changed
- `claim_task` with the current version re-assigns a task that is already claimed, because the spec's SQL only checks the version. Left as specified; a question for GP.
- Reads share the one Turso connection with the writer. The new two-store tests do not cover that. Left; revisit if a reader is ever seen to block a write.

Edit (2026-12-21): the open point that reads share the writer's connection was tested and found unsafe (`concurrent use forbidden`); see ADR 0018.

# 0006. Additions to the spike C Store: get_task, Db, two errors

Status: accepted, 2026-12-20

## Context
ADR 0005 lists the Store operations GP specified. Building against them showed three gaps.

## Decision
- `get_task(id) -> Option<Task>` is added. Without it nothing can observe a claim, so the contract tests could not check owner, state and version, and a server could not show a task.
- `connect(url)` returns the enum `Db`, which itself implements `Store` by delegating. Rejected: `Box<dyn Store>`, because async fns in traits are not dyn-compatible and boxing every future buys nothing for one or two backends.
- `Error` gains `Config` (bad URL) and `Unsupported` (a valid request for something not built yet, such as `postgres://` and `?mvcc` until their PRs). Both fit under `non_exhaustive`.
- Keyword search keeps the spike's raw `LIKE '%word%'`, so `%` and `_` in a keyword act as wildcards, ordered by `ts` then `id`. Rejected for now: escaping them, since the spike did not and no caller needs it. Revisit: if keywords come from untrusted input; escape in both backends and add a contract test.

## Consequences
Postgres adds a `Db` variant. The old insert/claim/search API from #3 is gone.

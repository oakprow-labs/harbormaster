# 0047. Failed scheduled checkpoints are reported

Status: accepted, 2026-12-21 (supersedes "failures are ignored" in ADR 0007 and ADR 0030)

## Context
Both scheduled loops, `TursoStore::checkpoint_every` and `Db::checkpoint_every`, discarded the result of `checkpoint()`. A server whose checkpoints kept failing let its WAL grow without any sign of it.

## Decision
- `checkpoint_every_with(.., interval, on_error)` on `TursoStore` and `Db` passes each failure to `on_error` and carries on with the schedule.
- `checkpoint_every` keeps its signature and behaviour, so the public API only grows.
- `harbormaster` prints `harbormaster: checkpoint failed: <error>` to stderr. It ignores a failed write there, because a panic would end the loop.

## Rejected
- Printing from `crewlog`: a library should leave the output to its caller.
- Changing the signature of `checkpoint_every`: it breaks callers.
- A channel on `CheckpointTask`: someone has to drain it, and it needs tokio's `sync` feature.
- A logging dependency for one message.

## Consequences
The stderr line has no end-to-end test: Turso locks the database file, so a test process cannot block the server's checkpoint. The callback is tested in `crates/crewlog/tests/busy.rs`.

Revisit: if repeated failures flood stderr, report only the first of a run.

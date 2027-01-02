# 220. Load promises are tested without timing where they can be

Status: accepted, 2027-01-02.

## Context

The server makes promises that only show under stress: a failed checkpoint, too many open files, replies nobody reads, a stop with a busy connection, a silent server, and a start on a large board. Two of them have time limits of 10 and 60 seconds, and one is about bounded time.

## Decision

- The 60 seconds of silence is tested by unit tests on tokio's paused clock, after a real connection is made.
- The bounded count is tested by the program Turso makes of the statement: the limit is counted down inside the scan.
- The stop that gives up is tested once against the binary, with the real 10 seconds. The final checkpoint of an MVCC board is tested on an ordinary stop, without a second wait.
- A failed checkpoint is caused the way docs/USAGE.md describes, by searches that overlap.

## Rejected

- Waiting the real 60 seconds against the binary: too long for every CI run (author's own).
- A setting that shortens the limits: a new name that users would see, only for tests (author's own).
- Timing the count on a small and a large board: depends on the machine, and a full count of one table could still pass (author's own).
- Counting rows read: the embedded Turso engine does not report them; `BatchResult::rows_read` in turso 0.9.0-pre.10 is documented as `None`.

## Consequences

- `harbormaster` tests build tokio with `test-util`.
- The counting test reads opcode names, which Turso may change.
  Revisit: Turso reports rows read, or a new version changes the program; replace the check in `turso_store.rs`.
- The checkpoint test rests on overlap, not on a forced failure.
  Revisit: it fails in CI without a code fault; force the failure with a file size limit instead.

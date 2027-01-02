# 212. Test what the server promises about addresses, set-up lines, log size and long lines

Status: accepted, 2027-01-02.

## Context

Several promises in docs/USAGE.md, docs/RUNBOOK.md and SECURITY.md had no test that fails when they are broken: the edges of most private ranges, an IPv6 peer over a socket, a server that stays up after refusing a peer, the set-up line on four pages, Turso's own checkpoint and the memory a very long line costs.

## Decision

The tests sit in the existing test files and use their helpers. Each private range that is not loopback is tried at both ends and both neighbours, with an empty allowlist, so that no socket is made and the error says whether the address counts as private. That a refused peer does not end the server is read from the serving task right after the connection closes, on the test's one-thread runtime, with no wait. The log limit is 8 MiB, twice the size at which Turso checkpoints on its own. The memory tests send 64 MiB and allow the peak to grow by 32 MiB, read from `VmHWM` on Linux.

## Rejected

- A new test file with its own helpers for each promise (author's own).
- Binding the private addresses for real: it needs them on an interface (author's own).
- Watching the server for a fixed time after a refusal: it adds a wait and depends on speed (author's own).
- Sending 200 MiB in the memory tests: 64 MiB already separates a reader that keeps the line from one that does not (author's own).
- A limit on time in any of these tests: a slow machine would fail them (author's own).

## Consequences

- The memory promise is not tested on Windows or macOS.
- The bind test depends on the wording of two refusals.
- The refused-peer check relies on the test runtime having one thread.
- Revisit: if a Turso upgrade moves its checkpoint size above 4 MB, raise the limit and the amount written in `writes_alone_do_not_grow_the_log_for_long`, and say the new size in docs/USAGE.md. Cheap to change.

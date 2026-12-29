# 0008. Minimal server and writer queue

Status: accepted, 2026-12-20; "a bad line leaves the connection usable" is changed by ADR 0053

## Context
SPEC.md asks for a minimal server over a `Store` with one internal writer queue (ADR 0002, point 6) so plain-mode Turso sees one writer.

## Decision
- `WriterQueue` runs `insert_note`, `insert_task` and `claim_task` one at a time on a single tokio task; reads (`get_*`, `count_notes`, `search_notes`) go straight to the store. A failed write replies with its error and the queue goes on.
- The wire format is one JSON object per line over TCP, with an `op` field (`insert_note`, `get_note`, `count_notes`, `search_notes`, `insert_task`, `get_task`, `claim_task`); replies are one JSON line, `{"error": "..."}` on failure, and a bad line leaves the connection usable. Rejected: an HTTP framework (a dependency tree for three operations); a binary protocol (hard to debug, and a C ABI is a separate decision, not in 0.1.0).
- `Server::bind` refuses any non-loopback address; the binary takes `<database-url> <127.0.0.1:port>`. Rejected: authentication for 0.1.0 (non-goal), so loopback-only is the safety.
- New dependencies: `serde` and `serde_json` (MIT OR Apache-2.0); tokio gains `rt-multi-thread`, `net`, `io-util`, `macros`, `sync`.

## Consequences
The JSON shape is provisional until 0.1.0-rc.1. A single writer caps write throughput at one transaction at a time; fine for this workload, revisit if it is not.

Edit (2026-12-29): `WriterQueue` skips a write whose caller dropped its future while the write still waited in the queue. Before, a claim was made for a Rust caller that had given up, and the task stayed taken until the lease ended. A write that has begun runs to its end on both backends, so a caller that gives up still has to read the task or note to know. Rejected: cancelling a write that has begun, which would be safe on Turso only and give the backends different rules. The server is not changed by this: it waits for each answer, also when the client has hung up.

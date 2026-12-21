# 0039. A reliability suite against the real binary

Status: accepted, 2026-12-21

## Context
GP's bar for internal use is that state and sync are reliable, and the aim is sharing across machines. The existing tests run the server in process. Crashes, a full disk and a dropped network need the real binary and a hostile environment.

## Decision
`crates/harbormaster/tests/reliability.rs` starts the real `harbormaster` binary and checks invariants, never timings:
- `kill -9` during writes, repeated on one database: every acknowledged note is present after each restart, nothing unsent appears. `HM_CRASH_CYCLES` and `HM_CYCLE_MS` stretch it into a soak (120 cycles passed in 464 s together with 600 racing tasks).
- Claim races: 12 clients over 150 tasks (`HM_RACE_TASKS`): one winner each, version bumped once.
- Restart mid-session, and a full disk (`RLIMIT_FSIZE`): errors, no corruption, acknowledged notes survive, writes resume.
- A TCP link that can be frozen or cut stands in for a network: a partition longer than a lease lets another machine reclaim and the old holder's renew returns false; two machines racing through separate links get one winner per task; a retry of a note after a cut is a no-op.

## Limits
`kill -9` and a size limit are process-level faults. They do not prove durability under power loss; that needs a VM or a device-mapper fault and GP's OK. The Postgres backend is not covered yet. Nothing here fences a partitioned holder that keeps working after its lease ran out: that needs the claim version carried on writes, a design decision.

## Rejected
- Timing assertions (latency, throughput): flaky on a shared 4-vCPU box.
- Mocking the disk or the network in process: it would test the mock.

# 181. A new test of the waker must catch a fault, or hold a promise, that no other test does

Status: accepted, 2026-12-31.

## Context

Faults were planted in the waker one at a time. Some passed every test. Tests were written for them, more than were needed.

## Decision

- A test was kept only if a planted fault fails it and no older test, or if it holds a promise of `docs/WAKER.md`, `docs/USAGE.md` or an ADR more narrowly than the older ones do.
- Each test that was to be left out got a second look by someone who argued for it. Three came back that way.

## Rejected

- Tests of an order that no document promises and that nobody would notice, such as that of pings of the same second, or of the wait after a failure and the hourly limit: they would stop a harmless change (the author's own). Two tests of which cause is named were kept, because a person acts on it: after five failures a session needs a reset, not patience, and a session that is held for a reason of its own is not said to wait for the limit for all.
- A test of a 1 ms poll: the settings allow 2 seconds or more (the author's own).

## Consequences

- Two faults still pass every test: the number of held sessions in one log line when there are more than 20, and the size limit of a state file of more than 64 MiB.
- Revisit: when the waker gets a new limit or cause; add its test in the same change. Cheap to change, as only tests rest on this.

Edit (2027-01-02): the two faults named under Consequences now fail a test each, in `crates/waker/tests/run/agents.rs` and `crates/waker/tests/wake/state_file.rs`.

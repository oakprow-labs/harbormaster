# 181. A new test of the waker must catch a fault that no other test catches

Status: accepted, 2026-12-31.

## Context

Faults were planted in the waker one at a time. Some passed every test. Tests were written for them, more than were needed.

## Decision

- A test was kept only if a planted fault fails it and no older test, or if it holds a promise of `docs/WAKER.md`, `docs/USAGE.md` or an ADR more narrowly than the older ones do.
- Each test that was to be left out got a second look by someone who argued for it. Three came back that way.

## Rejected

- Tests that hold something no document promises, such as the order of pings of the same second or of two causes that are both true: they would stop a harmless change (the author's own).
- A test of a 1 ms poll: the settings allow 2 seconds or more (the author's own).

## Consequences

- Two faults still pass every test: the number of held sessions in one log line when there are more than 20, and the size limit of a state file of more than 64 MiB.
- Revisit: when the waker gets a new limit or cause; add its test in the same change. Cheap to change, as only tests rest on this.

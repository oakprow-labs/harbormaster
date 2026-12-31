# 180. The clean-up loop of the manual is tested as it stands on the page

Status: accepted, 2026-12-31.

## Context

`docs/ATIF.md` gives a shell loop that removes the raw output of ended runs. A mistake in it would delete the raw output of a run that still goes. No test ran it.

## Decision

- The test reads the loop from the page at run time, so the page and the test cannot drift apart.
- It runs in a home folder made for the test and starts in a folder that must stay as it is. Before that it refuses a loop with any other path or any other `rm`.
- That the writer goes on is shown by an event it writes afterwards, not by waiting for a time.

## Rejected

- A copy of the loop in the test: it would pass when the page is wrong (the author's own).
- A container or another sandbox: a new tool for one test (the author's own).

## Consequences

- A reworded loop can fail the check of its text although it is right. Change the check with it.
- The test runs on Unix only, with the `tail`, `grep` and `rm` of the machine.
- Revisit: if the clean-up becomes a command of the program; then the loop and its test go. Cheap to change.

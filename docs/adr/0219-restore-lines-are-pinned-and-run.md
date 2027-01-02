# 219. The runbook's restore lines are pinned and run, and crash tests reuse the server helpers

Status: accepted, 2027-01-02.

## Context

`docs/RUNBOOK.md` says which Turso files to copy after a stop or a kill, and gives shell lines that restore a backup. No test ran either. No test killed the server during task creation with a blocker or during a finish.

## Decision

- The test holds the Turso lines of step 3 of "Restore" word for word and checks that the page has them. It runs them with `sudo` taken out and temporary folders in place of the system ones.
- The copy tests compare the whole board of the copy with a backup taken before the stop.
- The kill test sends one write at a time and counts the stored steps after each restart: every acknowledged one, and at most one more.
- The runbook tests are a module of `tests/commands.rs` and the kill test is in `tests/reliability.rs`, so they use the helpers there.

## Rejected

- Reading the lines from the page at run time and refusing dangerous ones by parsing the shell, in the manner of ADR 0180: the block moves and restores files, and a check of the text does not know every way to name a path (author's own).
- Asserting that the database file alone lacks writes after a kill: the page says only that recent writes may be in the logs (author's own).
- A separate test file with its own server and client code for each of these (author's own).

## Consequences

- A reworded restore block fails the test although it may be right. Change both together.
- The runbook tests run on Unix only.
- The second restore in the test waits over a second, as the old folders are named by the second.
- Revisit: if `restore` can write beside a board and swap the files itself; then the lines and their test go. Cheap to change.

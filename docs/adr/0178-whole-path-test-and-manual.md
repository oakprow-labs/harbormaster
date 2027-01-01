# 178. The whole path is tested with a killable writer, and the manual carries the units

Status: proposed, 2026-12-30.

## Context

The waker, the writer and the analyzer were each tested alone. One test has to show that a real waker's run ends in a flag, and that neither of the two readers can hold up the agent. Cargo gives a test the programs of its own package only.

## Decision

- `crates/analyzer/tests/whole.rs` runs a server and a waker inside the test, with a shell script as the agent, and the analyzer program.
- The writer is the test program started again, running the writer's `Watch`, so that it can be killed like the program.
- With the writer or the analyzer killed in the middle of a run, the run has to be over within 10 seconds of the agent going on. After a restart the run has to end with one flag and no event logged twice.
- The two systemd units are written out in `docs/ATIF.md`, as the waker's unit is in `docs/WAKER.md`.
- `crates/atif-writer/tests/manual.rs` checks two warnings of the manual against the program.

## Rejected

These are the author's own.

- Looking for the writer program in the target folder: it is not built when only the analyzer's tests are.
- Running the writer on a thread of the test: it could not be killed.
- Comparing the time of a run with and without the helpers: runs of under a second differ too much on a busy machine.
- Unit files of their own in the repository: a second copy of the paths beside the manual.

## Consequences

- The start-up of `harbormaster-atif-writer follow` is covered by the writer's own tests only.
- The analyzer is killed before it has raised a flag, so that a restart does not repeat a flag is left to the analyzer's own tests.
- `writer_process` shows as a test that passes and does nothing when it is run with the others.
- A slowdown of less than 10 seconds is not noticed.
- Revisit: the whole-path test should use the real program; move it to a package that can reach both, or give tests a way to build it. Cheap to change.

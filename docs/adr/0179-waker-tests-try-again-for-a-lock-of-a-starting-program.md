# 179. Waker tests try again for a lock that a starting program still holds

Status: accepted, 2026-12-31.

## Context

Waker tests run side by side in one process. A program being started holds a copy of every lock from fork to exec, so a released state lock can still be in use for a moment. Under load, tests failed on this. The output-limit test also failed when a second run of a session wrote to its file during the checks.

## Decision

- The test helpers try again on "in use", at most 500 times, 10 ms apart: the in-test waker, opening the state file, and the commands that the tests run to their end, except `stop` and `stop --now`.
- The start that must be refused while a waker runs is run once.
- The test that runs the waker program beside `status` starts it again if it ended with that error, limited by the 120 s wait and not by a count.
- A lock that a test itself holds on a run is unlocked before it is dropped.
- The output-limit test allows one start for each task.

## Rejected

- Retrying `stop --now`: it hides a fault in its own wait for the waker.
- Retrying `forget-run` for as long as it says the run has to be ended by hand: one wrong refusal would pass.
- Running the tests one at a time (the author's own alternative): slower, and it leaves the helpers open to the same failure under another runner.
- A longer time limit: the waker has already ended, so waiting does not help.

## Consequences

- Only test files change; the waker behaves as before.
- A real fault that makes the waker or a command release the state lock late, within the retries, is not seen by the tests that retry.
- Revisit: if the tests of one program no longer share a process, remove the retries in `tests/run/place.rs` and `tests/run/commands.rs`; cheap to reverse.

# 209. The waker limits and the checkpoint handle are tested, and crewlog examples stay short

Status: accepted, 2027-01-02.

## Context

ADR 0181 named two waker limits that no test covered. ADR 0007 says that dropping the checkpoint handle stops the schedule, and no test checked it. No crewlog call had an example.

## Decision

- The held-back count is tested at the first look and at a later one.
- The checkpoint handle test gives the schedule an error handler and checks, on a paused clock, that the handler is dropped.
- Rustdoc gets only short in-memory examples. Behaviour is tested in the tests folders.

## Rejected

- Checking that the WAL is not emptied after the interval: the checkpoint runs on the store's own thread, so the result would depend on speed (author's own).
- Long examples that work on database files or poll the schedule: they bury the API documentation under test code (author's own).
- A test of the read cap on the state file: it changes no answer, and would need a memory measurement (author's own).

## Consequences

- The checkpoint test rests on the handler being owned by the schedule's task.
- Revisit: if the schedule hands its error handler to something that outlives it; observe the task's end another way in `crates/crewlog/tests/checkpoint.rs`. Cheap to change, as only tests rest on this.
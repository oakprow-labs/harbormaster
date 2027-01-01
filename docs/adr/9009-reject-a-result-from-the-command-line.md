# 9009. Reject a result from the command line

Status: proposed, 2026-12-31. Adds to [ADR 9007](9007-failure-memory.md) and [ADR 9008](9008-report-and-read-failures-over-the-wire.md).

## Context
A task can be `done` and its result still be wrong. The person who sees that had no command
to say so, and later sessions could not find out.

## Decision
- `harbormaster reject-result <address> <task> <summary>` records a failure of the kind
  `rejected` with the request `report_failure`, and prints its id. There is no new request.
- `claim_version` is the version that the task has. A `done` task keeps the version of the claim
  that finished it, so the record says whose result it was. The command reads the task first and
  sends nothing if there is none.
- `author` is `person`, since the server knows no names of people. The time is the server's.
- The task does not change. If the answer is lost, the command says that the failure may have been
  recorded.

## Rejected
- `owner` as the author: the owner of a task is the session that holds it, so the record would
  read as if that session had written it.
- 0 as the claim's version: nobody could tell which of several attempts was rejected.
- A second name, `reject`: scripts would come to depend on both.
- Opening the task again: a `done` task cannot be reopened, since tasks that waited for it may have
  gone on ([ADR 0068](0068-a-task-can-be-cancelled.md)).
- Refusing a task that is not `done`: a person may reject what a session has delivered before the
  session has ended its claim.

## Consequences
- Every run adds a record that nothing removes, also if it is the same one again.
- Any client can send the same record, so `rejected` and `person` do not prove that a person did.
- For a task that is not `done`, the version can be one that no claim had.

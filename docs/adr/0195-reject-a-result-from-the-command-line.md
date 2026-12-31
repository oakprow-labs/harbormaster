# 195. Rejecting a result from the command line

Status: proposed, 2026-12-30. Adds to [ADR 0164](0164-failure-memory.md).

## Context

An owner sometimes rejects the result of a task and wants that rejection kept with the
failures. The server already has `report_failure` and the client has the connection code
that the commands of a person use. The owner runs the command on the machine that can
reach the server; it needs no new request or reply, so older clients are unaffected and an
older server answers `unknown variant`.

## Decision

- `harbormaster reject-result <127.0.0.1:port> <task> <summary>` records one failure of
  kind `rejected` through `report_failure`. `reject` is another name for the command.
- The record has a new id `rejected-<nanos>-<process>-<counter>`, `claim_version` 0,
  `author` `owner`, `ts` the command's clock, the given task and summary, and empty
  `start_commit`, `fingerprint` and `files`, with no `parent`.
- On success the command writes `rejected <task>: failure <id>` to stdout and exits 0.
- An unknown task is the server's `no_such_task` refusal and writes nothing. A server that
  is too old to know `report_failure` gives the common too-old message and writes nothing.
  A broken connection after the request was sent says the failure may have been recorded.
- The command changes no task. A failure record gives no permission and turns off no check.

## Rejected

- A new request for rejections: `report_failure` already stores exactly this record, and a
  new request would change the wire for no field that the command needs.
- Changing the task state in the same command: the brief asks only to record the failure,
  and a record is not permission to reopen or otherwise change a task.
- Asking the owner for an author name: the command has no identity to take from the
  machine, and `owner` says who ran it without pretending to name a person.
- A deterministic id from the task and summary: two rejections of the same task with the
  same words are two records, and a retry cannot tell them apart.

## Consequences

- Every run adds one permanent failure row when the task exists and the server knows
  `report_failure`.
- A connection lost after sending may have stored the record; the message says so, and
  `list_failures` shows it.

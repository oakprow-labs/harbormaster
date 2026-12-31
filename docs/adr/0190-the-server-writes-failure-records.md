# 190. The server writes failure records itself

Status: proposed, 2026-12-30. Adds to [ADR 0164](0164-failure-memory.md).

## Context
The failure tables and store calls are in, but nothing writes a failure when a task ends
badly or a claim is taken over after its lease ran out. The server has no request for a
failure, and no existing request or reply should change. A record that is written after
the task change could be lost by a crash, or written twice when two clients race.

## Decision
- The store writes the failure in the same transaction as the task change, and only when
  that change happened. A call that answers false or is refused writes nothing.
- `finish_task` with outcome `failed` writes one failure with kind `failed`, the claim's
  version, the claim's owner as `author`, and the call's `now` as `ts`.
- `reclaim_expired`, and `assign_task` or `cancel_task` of an expired claim, write one
  failure with kind `lapsed`, the expired claim's version, the expired claim's owner as
  `author`, and the call's `now` as `ts`. An open task that is assigned or cancelled has no
  claim to lapse and writes none.
- `finish_task` with outcome `done` and `release_task` write nothing. A release is not a
  failure.
- Every failure is written, including the first; there is no minimum count.
- The id is made from the task, the claim version and the kind:
  `task-failure-` followed by 32 lowercase hex digits of a 128-bit FNV-1a hash of those
  three length-prefixed fields. If a failure with that id is already there, because a task
  row was deleted and made again, the transaction adds `-2`, `-3` and so on until the id
  is free. The summary is `task failed` or `claim lapsed`. The other fields are empty:
  `start_commit`, `fingerprint`, `files` and `parent`.
- On Turso the change and the insert are one immediate transaction. On Postgres they are
  one write transaction that locks the task row before reading the old owner. Two callers
  that race at the same version have one winner; only its transaction writes a failure.
- No request, reply or client changes. A failure record gives no permission and turns off
  no check.

## Rejected
- Writing the failure in a second call after the task change: a crash between the two
  would lose it, and two callers could both write one.
- Letting the server take an author from the new owner for a lapse: `assign_task` and
  `cancel_task` have no new owner, and the claim that failed was the old owner's.
- Using the raw task id in the failure id: a task id can be 1,024 bytes and contain text
  that a failure id may not, while the hash is always short and valid.
- Recording a release as a failure: the task is open again, not failed.
- Waiting for a second failure before recording: a first failure is the one worth keeping.
- A new request for a client to record these: it would extend the wire format, and the
  server already knows what happened.

## Consequences
- A board gets one failure for each failed finish and each claim that is taken over after
  it ran out. Repeating a call that already won writes no second record.
- A backup and a restore carry these records like any other failure (ADR 0164).
- A task row deleted by hand and made again with the same id can get a second failure
  with the same base id and a suffix; both records stay.
- The failure's `ts` is the operation's `now` at the server, not a new column.

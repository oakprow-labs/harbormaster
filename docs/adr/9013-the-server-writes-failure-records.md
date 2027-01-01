# 9013. The server writes failure records itself

Status: proposed, 2026-12-31. Adds to [ADR 9007](9007-failure-memory.md).

## Context
The tables and store calls for failures are there, but nothing writes a failure when a task
ends badly or a claim runs out. A record written after the task change could be lost in a
crash, and a client that has to send it may be the one that crashed.

## Decision
- The store writes the failure in the transaction that changes the task, and only if the
  task changed. If the failure cannot be stored, the task does not change.
- `finish_task` as `failed` writes a failure of the kind `failed`.
- `reclaim_expired`, and `assign_task` or `cancel_task` of a claim whose lease has ended,
  write one of the kind `lapsed`. A lease that ends writes nothing until one of these calls
  comes.
- A finish as `done`, a release, and an open task that is assigned or cancelled write none.
- `claim_version` is the version of the claim that failed or ran out, `author` its owner
  and `ts` the call's `now`, which is the server's clock. The summary is `task failed` or
  `claim lapsed`. The other fields are empty. The first failure is recorded like any later
  one.
- A claim takes an owner of any length, and a record at most 200 bytes, so `author` is the
  first 200 bytes of a longer one, cut between two characters. A task whose id is over 1,024
  bytes, from before that limit, gets no record. Both can still be failed and freed.
- The id is `task-failure-` and 32 hex digits: the 128-bit FNV-1a hash of the length of the
  task id, the task id, the claim's version, the length of the kind and the kind, each
  number as 8 bytes with the highest first. If the id is taken, by a task whose row was
  deleted by hand and made again or by a hash that clashes, `-2`, `-3` and so on follow.
- On Turso this is one immediate transaction. On Postgres it is one that locks the task
  first, after the limit of its repo in a takeover, with the limits of 5 and 3 seconds that
  a claim has. A finish as `done` stays one statement.
- No request and no reply changes. A record gives no permission and turns off no check.

## Rejected
- Writing the failure in a second call after the task change: a crash between the two
  would lose it.
- Refusing the change if the owner's name does not fit a record: a client could claim a task
  under a name of 201 bytes, and nobody could take it over, assign, cancel or fail it.
- A limit on the owner's name in a claim: it would refuse clients that work today, and would
  not help with claims that are stored already.
- The new owner as the author of a lapse: `assign_task` and `cancel_task` have none, and it
  is the old owner's claim that ran out.
- The task id as a part of the failure's id: it can be 1,024 bytes long and have characters
  that a failure's id may not.
- An id from the time, the process and a counter: it needs no check for a clash, but the
  store reads no clock, and the id of a record could not be worked out from its claim.
- Recording a release: the holder gave the task back in time.
- Recording a lapse when the lease ends: nothing in the server watches leases.
- A request for clients to record these: the server knows what happened, and the client may
  be gone.

## Consequences
- Each failed finish and each lapsed claim that is taken from its owner adds a row for good.
  Nothing removes them, and a backup carries them.
- A call that is repeated after a lost reply finds the task changed. It answers false, as
  before, and records nothing.
- On Postgres a failed finish, an assignment and a cancellation can now be `Busy` after 5
  seconds behind a lock, where they waited without end. They take a few round trips instead
  of one. On Turso, measured on one machine, a failed finish and the assignment or
  cancellation of an open task take about 1 ms more on top of 4 ms, and one of a claim that
  ran out about 1.5 ms more.
- Two owners whose names share their first 200 bytes look the same in the records.
- The kinds `failed` and `lapsed` and the form of the id are stored for good.
- No arrival time is stored: `ts` is the server's own time here. It stays open for failures
  that a client sends (ADR 9007).

Revisit: when a client can send a commit, a fingerprint or a summary of its own, decide
whether that is a second record or a field of this one.

Edit (2026-12-31): a client can send a failure now ([ADR 9008](9008-report-and-read-failures-over-the-wire.md)).
It is a second record beside the store's own, with a time from the server too, and it cannot
have an id that starts with `task-failure-`.

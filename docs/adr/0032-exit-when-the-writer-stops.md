# 0032. The server exits when its writer task stops

Status: accepted, 2026-12-21. ADR 0058 adds a second reason for the writer to stop: the server no longer holds its database.

## Context
All writes go through one task (ADR 0002). If a store call panics, that task ends, every later write fails with "the writer queue has stopped", and reads, accept and the process carry on. A process supervisor never sees a failure, so nothing restarts the server. Found in the 0.1.0 review.

## Decision
`WriterQueue::stopped()` resolves when the writer task has ended. `Server::serve` races it against `accept`, logs, and returns; the binary then exits with status 1. Pending and later writes already fail with an error, not a hang, because the reply channels close with the task.

## Rejected
- Restarting the writer task in place: after a panic inside the store the connection state is unknown, and a clean process restart reopens the database.
- Leaving the server up and failing writes: it looks healthy and is not.

Revisit: if a panic proves recoverable, supervise and respawn in `WriterQueue::new`; `stopped()` stays as the signal for a writer that cannot be restarted.

# 0032. The server exits when its writer task stops

Status: accepted, 2026-12-21. ADR 0058 adds a second reason for the writer to stop: the server no longer holds its database. Updated 2026-12-23: replies in progress are written before the exit.

## Context
All writes go through one task (ADR 0002). If a store call panics, that task ends, every later write fails with "the writer queue has stopped", and reads, accept and the process carry on. A process supervisor never sees a failure, so nothing restarts the server. Found in the 0.1.0 review.

## Decision
`WriterQueue::stopped()` resolves when the writer task has ended. `Server::serve` races it against `accept`, logs, and returns; the binary then exits with status 1. Pending and later writes already fail with an error, not a hang, because the reply channels close with the task.

## Rejected
- Restarting the writer task in place: after a panic inside the store the connection state is unknown, and a clean process restart reopens the database.
- Leaving the server up and failing writes: it looks healthy and is not.

Revisit: if a panic proves recoverable, supervise and respawn in `WriterQueue::new`; `stopped()` stays as the signal for a writer that cannot be restarted.

Edit (2026-12-23): replies before the exit. `serve` used to return the moment the writer stopped, and the process ended while replies were still on their way. A client whose write had been refused saw a closed connection, which looks the same as a write that was stored and whose reply was lost.
- `serve` now closes the listener, tells each connection to stop, and waits until they have. A connection answers the request it is handling, then closes, as on a signal (ADR 0046). Requests not yet read are not run.
- It waits at most 5 seconds. After that a client that does not read its reply, or a read that hangs, loses its connection. If Postgres is unreachable, reads can hang, so the exit can come up to 5 seconds later than ADR 0058 says.
- The exit status stays 1, also if a signal arrives during the wait.
- Only this stop had the fault, whatever its cause: another server has the database, the server cannot take its lock again (for example because Postgres is unreachable), the database is newer, or the writer panicked. A stop by signal already waited.
- A client that sends several requests without waiting for replies can still lose a reply, as in ADR 0046. So can one whose request arrives just as the server stops: it is not run, and the client sees only a closed connection.
- Once the server runs, a failed write to stderr is ignored, as in ADR 0047. A panic there, for example because the log collector died, would end the process without the last replies and with status 101.

Edit (2026-12-23): rejected for the replies before the exit:
- Waiting in the binary instead of in `serve`: a program that uses the library and exits when `serve` returns would keep the fault.
- The 10 seconds of ADR 0046: this server is already down, and its supervisor can restart it only after it has exited.

Edit (2026-12-23): tests for the replies before the exit: `every_waiting_client_has_its_reply_when_serve_returns` in `harbormaster/src/server.rs`; in `harbormaster/tests/reliability.rs`, the tests named `every_waiting_client_is_…`, `a_client_that_does_not_read_cannot_hold_a_stopped_writer_nor_a_signal_hide_it` and `a_signal_stops_the_server_cleanly_with_a_stuck_client_when_nobody_reads_the_log`. No test covers an unreachable Postgres; that was tried by hand.

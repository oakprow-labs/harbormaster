# 0046. Graceful shutdown on SIGINT and SIGTERM

Status: accepted, 2026-12-21.

## Context

The usage guide calls Ctrl-C and `kill` a clean stop, but the server handled
neither: the process died mid-request and left its WAL behind.

## Decision

- On the first SIGINT or SIGTERM the binary drops the `Server::serve` future.
  The listener closes, and each connection answers the request it is handling,
  then closes. Requests not yet read are not run.
- The binary waits until the connections and the writer task have released the
  database, for at most 10 seconds, so a client that never reads its reply
  cannot keep the process alive.
- The periodic checkpoint stops and one final checkpoint runs. If it fails the
  server prints the error and exits 1; the WAL stays on disk for the next start.
- A second signal is ignored.
- Only the drain is capped, not the final checkpoint: a slow checkpoint can be
  stopped only with SIGKILL, which the WAL survives.
- A client that pipelines requests may see a reset and lose a reply already
  written; the write itself is durable.

## Rejected

A public `serve_until(shutdown)` method. Dropping the future needs no new API.
It does change one behaviour for library users: aborting `serve` now also
closes the open connections.

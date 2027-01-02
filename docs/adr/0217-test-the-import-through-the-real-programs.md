# 217. Test the rest of the plan import through the real programs

Status: proposed, 2027-01-02. Builds on [ADR 0215](0215-the-import-reports-and-never-removes-a-link.md) and [ADR 0216](0216-import-a-plan-with-a-command.md).

## Context

The import of a plan came with tests of its main path and of what it refuses. Many other cases had no test of their own, such as older and changed plans, done tasks, notes, interrupted runs and parallel runs.

## Decision

Test them through the command and a running server, on Turso, on Turso with MVCC, and on Postgres where one is set. Where a case needs it, a proxy between the two acts between requests, answers in the server's place or cuts the connection.

## Rejected

Calling the import code from a test with a made-up server: it would not show what the two programs do together. This alternative is the author's own.

## Consequences

The tests start real programs, so they cost more time than unit tests.

Revisit: if these tests become slow or fail from timing, move the cases that need no running server to unit tests beside the import code.

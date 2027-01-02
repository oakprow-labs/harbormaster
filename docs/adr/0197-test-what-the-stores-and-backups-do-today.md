# 197. Add tests of what stores and backups do today

Status: accepted, 2027-01-02.

## Context

Several things that the stores, upgrades and backup commands already do had no test, so a change could break them unseen.

## Decision

Add tests only, for behaviour as it is now, and make four existing tests assert more. Tests that run on each database are shared contract tests or loop over every database. Rows that the API cannot make, such as a claim without a lease, are written straight into the database.

## Rejected

Leaving these tests to the changes that next touch this code (the author's own alternative): a test written together with a change does not show what the behaviour was before it.

## Consequences

A change to any of these behaviours now fails a test and has to be made on purpose.

Revisit: one of these behaviours is to change; change its test in the same PR and list it there.

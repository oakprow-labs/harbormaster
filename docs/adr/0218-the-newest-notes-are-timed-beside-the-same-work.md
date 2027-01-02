# 218. The newest notes are timed beside the same kind of work, and their plan is tested

Status: accepted, 2027-01-02.

## Context

`the_newest_notes_take_no_longer_than_a_search_of_every_note` compared finding the newest notes with a text search on Turso and with a count on Postgres. The ratio of two kinds of work depends on the machine: the test failed on slow machines and on Arm although the query was right.

## Decision

- The measure is a search of every note for the 20 newest ids alone. The right query does that and little more; a wrong one does it too and then sorts or cuts every body. The limit is the one of the other tests in the file, three times the measure plus 10 ms.
- Two tests read the query plan and use no clock: on Turso no cursor that goes through a whole table may read the body, and on Postgres nothing may be made of a body before the newest notes are picked. Each also runs wrong queries and requires that they are caught, so that a new format of the plan fails the test.
- The SQL of `list_recent_notes` is in a function of each store, unchanged, so that the tests see the query that runs.

## Rejected

- A wider limit for the old measure: it would fit one more machine and not the next (author's own).
- The plan tests alone: they know the two stores' plans, not what a query costs (author's own).

## Consequences

- The plan tests depend on what `EXPLAIN` prints. A later index on the time of a note takes the sort out of the Postgres plan, and its test has to be rewritten then.
- Revisit: if an upgrade of Turso or Postgres changes its plans; change `the_newest_notes_are_found_without_reading_every_body` or `the_newest_notes_are_picked_before_their_bodies_are_cut`. Cheap to change.

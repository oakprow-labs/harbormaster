# 9010. Send failure events and lessons, and list the lessons of a repo

Status: proposed, 2026-12-31. Adds to [ADR 9007](9007-failure-memory.md) and [ADR 9008](9008-report-and-read-failures-over-the-wire.md).

## Context
A client can report a failure, but not what happened to it later, nor what it teaches. The
store's list of lessons gives all of them, of every repo.

## Decision
- **Requests:** `add_failure_event`, `propose_lesson` and `list_lessons`, with methods of those
  names in the client. They refuse a field they do not know (ADR 0076). The only tool is
  `lesson_propose`.
- **Time:** the server sets the `ts` of an event, and an event sent again keeps its first one,
  as for a failure (ADR 9008).
- **A lesson is only proposed:** it starts as `new` with both counts at 0. A request that names a
  state or a count is refused.
- **`paths` must be there** in `propose_lesson`, and an empty list is the whole repo. A sender
  that forgets it does not address everyone.
- **List:** `list_lessons` takes `repo` and optionally `paths`, `after` and `limit` (20 when left
  out, at most 200). It gives them in id order. The store goes through the lessons of the repo
  and keeps only those it will send (`list_lessons_for` with a `LessonFilter`), so the server
  never holds more than 200.
- A path matches one in the same words. A lesson without paths matches every path.

## Rejected
- Every lesson of the repo in one reply, filtered in the server: anyone can add lessons without
  end, and each request would hold all of them in memory.
- A cut list with nothing after it, as for the newest failures: a lesson has no time, so there is
  no newest one, and those behind the limit could never be read.
- Folders and patterns in `paths`: the databases match them differently, and nothing needs them yet.
- A query on the JSON of `paths` in the database: the two databases write it differently.

## Consequences
- Whoever has their own `Store` in Rust must add `list_lessons_for` and `get_failure_event`.
- No request reads events, and no request or tool changes the state of a lesson or shows one to
  a session. Until then a proposed lesson does nothing.
- Anyone who can reach the server can propose a lesson for any repo. Whatever shows lessons to
  sessions has to mark them as the words of another agent, and has to say which state it shows.
- A list with `paths` that few lessons name reads all lessons of the repo.

Revisit: when lessons are shown to sessions; decide who may make one `active`.

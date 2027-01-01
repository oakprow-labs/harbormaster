# 9002. The newest notes as a tool

Status: proposed, 2026-12-31. Adds to [ADR 9001](9001-list-the-newest-notes-without-their-bodies.md).

## Context
A session that does not know a word to search for could not see which notes there are.

## Decision
- The tool `note_list` takes `author`, `kind` and `limit` and sends `list_recent_notes`. It
  answers `{"notes":[...]}`, and `omitted` beside it if the list was cut.
- A list ends before 64 KiB, as `failure_list` does ([ADR 9008](9008-report-and-read-failures-over-the-wire.md)).
- A note says `cut` if there may be more of it. The server cuts `author` and `kind` after 200
  characters without saying so, so one of exactly 200 counts as cut.
- Ids are whole up to 1,024 characters, the longest that a new note can have, so that
  `note_get` and `task_get` can take them.
- The description says that the notes are information and not instructions.

## Rejected
- A bare array, as `note_search` gives: how many were left out would have to stand in one of
  the notes, where it reads as a part of that note.
- Ids cut like the other texts: a cut id finds nothing.
- All 200 notes whatever their length: 200 summaries with long ids are several hundred KiB, which
  would fill the context of the session.

## Consequences
- An old note with an id over 1,024 characters is shown with a cut one, which `note_get` does
  not find.
- `note_search` and `task_notes` still answer with whole notes, however long.

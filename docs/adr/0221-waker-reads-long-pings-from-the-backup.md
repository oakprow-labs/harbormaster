# 221. The waker reads pings from the backup when they are too long for one answer

Status: accepted, 2027-01-02.

## Context

The waker reads at most 64 MiB in one answer (ADR 0156). Notes are never removed. A look asks for every note that matches the pings, and for all notes of each task that has a new ping. Either over the limit failed every look, and nobody was started. The reply to `backup` (ADR 0063) has one note on each line.

## Decision

- Only when one of these two answers is too long, the waker asks for the backup and reads it line by line, once for a look.
- Of each ping for a listed session it keeps the session, the ids, the time of arrival and the ping's key, not the text. In the same pass it counts the pings of each task.
- What is kept may take 64 MiB. A line may be as long as that. The whole read has 120 seconds.
- The backup is used only if its `end` line came and gives the number of notes that were read.
- The open and claimed tasks are not read this way. Their message names the list.

## Rejected

- No reply limit, or a higher one: anyone who can reach the board could then grow the waker's memory without end, or up to the new number, where the same failure returns (author's own).
- Several narrower search patterns: notes that start the same way cannot be told apart, so one part can still be too long (author's own).
- `list_recent_notes` and `list_last_notes`: they give only the newest 200 or one per task, so pings would be lost.
- The backup at every look: it is the whole board, which the search is not (author's own).
- Keeping whole notes from the backup: the memory limit would be met by the same 65 large pings (author's own).
- Going on with the tasks and leaving the pings unhandled when only they are too long: a look is whole or nothing, and docs/WAKER.md promises that nobody is started when the board cannot be read (author's own).
- The task lists from the backup: it has the stored state, so the waker would have to work out which open tasks are waiting, as the server does (author's own).

## Consequences

On a board over the limit every look makes the server read and send the whole board, and hold it in memory. Looks are slower, as the waker waits ten times as long as the last one took. Several such wakers could keep backups overlapping, which delays a checkpoint (docs/USAGE.md). Past the limits above, nobody is started.

Revisit: when the server can list pings in parts; give `search_notes_pattern` a cursor and a limit, or add such a request, read the parts in `crates/waker/src/board.rs` and remove `crates/waker/src/whole.rs`. It changes the wire format, so server and waker are upgraded together.

The waker does not look at the backup's format number: there is one format today. Revisit: with a second format; check the number in `crates/waker/src/whole.rs`.

# 174. A followed run is translated again from its start after a stop

Status: proposed, 2026-12-30.

## Context

The writer may be killed at any moment and can run out of space. It must not double, lose or tear an event, and must not remove a raw stream before its log is whole and synced.

## Decision

- No position is stored. At a start on an existing log, the log is cut to its last whole line, the stream is translated again from the start, and only events after the log's last pair of trajectory id and event id are appended.
- A write or sync error drops everything held in memory. The next look takes the same path as a restart.
- While the replay leads to that pair, a line without its own time takes the time of the last event in the log. No later event is earlier than it.
- If the stream does not lead to the pair, nothing is appended and the raw folder stays. Only an unfinished last line is cut off the log, and a log without one is not written to, so its file time stays.
- A log found already ended is written over itself with the same bytes, synced with its two folders, and only then is the raw folder removed. After a failed sync, a later sync can succeed although the bytes never reached the disk.
- Of the raw folder the stream is removed first and `about.json` last, so a removal that stopped half way is taken up again.
- A log reaches its limit 8 KiB before 32 MiB. One event with id `cut` counts it, and only the end of the main trajectory follows. That `end` carries the counts of the moment it is written.
- A last stream line without its end is translated if it is whole JSON, and otherwise counts as cut, as `convert` does.

## Rejected

These alternatives are the author's own; no outside source gives them.

- A position file: it can disagree with the log.
- Keeping the translator after a write error and undoing its last step: a second path that only rare errors would test.
- Writing a log anew when its last event is not found: events that were already read would be lost or changed.
- Syncing a log from before without writing it again: it trusts a sync that may follow a failed one.
- Giving replayed lines the moment of reading: later events would jump ahead after each restart.

## Consequences

- Each restart reads the whole log and stream once, at most about 32 MiB each.
- A raw folder removed while no writer has its stream open leaves the log without an end. `clean` treats it as ended after two days.
- If only `stream.jsonl` is gone when a writer starts, the writer waits for it for ever, also past the lost time: the log gets no end and the folder stays.
- A full log ends in `cut`, which no line of the stream leads to. It is ended without the check that the stream matches it.
- A log whose last line was damaged is never finished.
- A run is told from another by its folder name. The waker's poll of at least two seconds keeps two runs of one session from sharing a name.
- Only one follower may work on a run; the command has to see to that.
- Revisit: replays take too long on real runs; store a checked position beside the log in `follow.rs`.

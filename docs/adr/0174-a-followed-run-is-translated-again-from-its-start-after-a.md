# 174. A followed run is translated again from its start after a stop

Status: proposed, 2026-12-30. Updates ADR 0162.

## Context

The writer may be killed at any moment and can run out of space. It must not double, lose or tear an event. The log leaves out and cuts things, so the raw output of a run can be needed after the log is written.

## Decision

- No position is stored. At a start on an existing log, the log is cut to its last whole line, the stream is translated again from the start, and only events after the log's last pair of trajectory id and event id are appended.
- A write or sync error drops everything held in memory. The next look takes the same path as a restart.
- While the replay leads to that pair, a line without its own time takes the time of the last event in the log. No later event is earlier than it.
- If the stream does not lead to the pair, nothing is appended. Only an unfinished last line is cut off the log, and a log without one is not written to, so its file time stays.
- Following a run removes nothing. The raw folder stays complete beside the ended log. The waker removes old run folders past 256 MiB or 100 folders, oldest first (ADR 0167); in the next part the writer also removes raw files once they are 14 days old, like the logs. ADR 0162 had the raw output deleted once the log is finished and synced; that no longer holds.
- A run is reported as ended once its log and the two folders are synced. A log found already ended is synced and not written, so its file time stays. After a failed sync in the same process it is first written over itself with the same bytes, because a later sync can succeed although the bytes never reached the disk.
- The removal of the files of a run is a function of its own, `remove_run`. It takes four known names, the stream first and `about.json` last, so a removal that stopped half way can be taken up again, and then the folder if it is empty.
- A log reaches its limit 8 KiB before 32 MiB. One event with id `cut` counts it, and only the end of the main trajectory follows. That `end` carries the counts of the moment it is written.
- A last stream line without its end is translated if it is whole JSON, and otherwise counts as cut, as `convert` does.

## Rejected

These alternatives are the author's own; no outside source gives them.

- A position file: it can disagree with the log.
- Keeping the translator after a write error and undoing its last step: a second path that only rare errors would test.
- Writing a log anew when its last event is not found: events that were already read would be lost or changed.
- Removing the raw folder as soon as the log is synced: the log leaves out and cuts things, and nothing could be looked up or translated again.
- Writing an ended log again at every start: the raw output is there, so a log that lost its end is found without it and is translated again.
- Syncing again after a failed sync without writing first: the sync can succeed although the bytes never reached the disk.
- Giving replayed lines the moment of reading: later events would jump ahead after each restart.

## Consequences

- Each restart reads the whole log and stream once, at most about 32 MiB each. For an ended run only the log is read, but every start reads each kept log once to find its end.
- The raw output is not masked and has secrets in it for as long as it is kept, readable only by the same user. Until the next part, age does not remove it.
- The memory of a failed sync ends with the process. A new one only syncs, so a log can then lose its end in a power loss; it is translated again if the raw folder is still there.
- If an ended log is removed while its raw folder stays, the next start writes the log anew. `clean` removes logs and not raw folders.
- A raw folder removed while no writer has its stream open leaves the log without an end. `clean` treats it as ended after two days.
- If only `stream.jsonl` is gone when a writer starts and the log has no end, the writer waits for it for ever, also past the lost time: the log gets no end and the folder stays.
- A full log ends in `cut`, which no line of the stream leads to. It is ended without the check that the stream matches it.
- A log whose last line was damaged is never finished.
- A run is told from another by its folder name. The waker's poll of at least two seconds keeps two runs of one session from sharing a name.
- Only one follower may work on a run; the command has to see to that.
- Revisit: replays take too long on real runs; store a checked position beside the log in `follow.rs`.

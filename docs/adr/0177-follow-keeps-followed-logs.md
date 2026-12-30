# 177. follow keeps the logs of the runs it follows

Status: accepted, 2026-12-30.

## Context
`follow` runs the rules of `clean`, which count a log that has not changed for two days as ended. A run can be that quiet and still be followed, and its log could then be removed while the run went on. The errors of `convert` did not say which of its two paths they were about.

## Decision
- The clean of `follow` leaves out every run the watch still follows, including one that is broken or left alone. Their logs are neither removed nor counted towards the size limit. The public `clean` is unchanged.
- A run whose log is ended is not one the watch still follows, although it is remembered while its run folder is there. Its log goes by the rules of `clean`, and its raw output before it. While removing the raw output fails, that log does not go by age, but it is counted and can go by size (ADR 0175).
- This replaces what ADR 0175 says about the hourly clean and the log of a followed or broken run.
- A look that cannot list STREAMS does not clean: a run it has not listed yet would not count as followed. The next good look cleans if it is due.
- A run with `about.json`, no `stream.jsonl` and no log, whose latest end is five minutes past, is what a removal of raw files leaves if it stops half way and its log goes too. The watch finishes it with `remove_run`. `Follower` itself still removes nothing.
- An error in opening STREAM or making LOG begins with `STREAM: ` or `LOG: `. The path itself is not printed.

## Rejected
- Counting followed logs towards the size limit without removing them: quiet runs would push out other ended logs.
- Printing the path: it can hold any bytes, and the usage words are enough to tell the two apart.

- Cleaning when STREAMS cannot be listed but some runs are known: a run started since the last list would still lose its log.
- Waiting for ever for the stream of such a run: its folder would stay until the waker needs the room.

These alternatives are the author's own.

## Consequences
- The logs of followed runs can take the folder over the size limit, by at most 32 MiB for each log that the writer wrote.
- The log of a run that stays broken or left alone is kept as long as its run folder is there.
- A `clean` run beside `follow` can still remove the quiet log of a followed run.
- While STREAMS cannot be listed, `follow` removes no log and no raw output, so both can stay longer than their limits.
- A run whose stream somebody else removed before it had a log loses `about.json` and `end.json` too, five minutes after its latest end. An empty folder for it can stay in LOGS.
- Revisit: if kept logs fill the disk; count them in `clean_but` and remove only the others. Cheap to change.

# 176. The analyzer follows logs in small turns and reads multi four deep

Status: proposed, 2026-12-30.

## Context

- The analyzer has to flag a run while its log grows, and go on after a stop at any moment.
- A log may be written or changed by an attacker.
- Each level of `canonical.multi` cost one more copy of everything inside it while a record was built. A 32 MiB log of lines nested 38 levels deep took several seconds in a release build.

## Decision

- `harbormaster-analyzer follow LOGS` looks about once a second at every run folder that is not done. Plain loop, one thread.
- Between two looks no log is open and no line of one is held. Each look reads whole lines from where the last one ended: at most 4 MiB, or up to the first line end after that. A line over 16 MiB is passed to the reader in parts, which it does not keep.
- The reader leaves out `multi` nested more than 4 deep before it builds the record, and then gives `Entry::TooDeep`. The rules raise `log-incomplete`.
- `flags.jsonl`: `{"format":1}`, one line per flag, `{"done":true}` after the main trajectory's `end`. Each addition first reads the file, cuts an unfinished last line and adds only what is missing. A file that does not begin with that first line, or a part of it, is not touched.
- Each flag is printed as soon as its log is read, before it is written, so a stop between the two repeats it on standard output and never in the file.
- Standard output carries the flag, the run (the folder name), the count and the event id. A run or event id is printed only if it is at most 100 of ASCII letters, digits, `.`, `_`, `:` and `-`; an event id may also hold `#`, which the writer uses to number the events of one line. Any other id is left out, not cut.
- One follower per LOGS, by a lock on `analyzer.lock`.

## Rejected

These alternatives are the author's own; no outside source gives them.

- Keeping each log open with its unfinished line in memory: many logs with long unfinished lines would hold gigabytes.
- Capping only the depth that the rules walk: the cost is in building the record, before the rules see it.
- A time limit for each log in a turn: it cannot stop in the middle of one line, and leaves the cost as it is.
- A thread for each log: more memory and no bound on the work.
- Printing after writing: a stop between the two would lose the flag on standard output.
- Printing from a second thread, so that a reader that stops does not stop following: a flag could then be written before it is printed.
- Printing the event id escaped and cut: it could still carry a path or a sentence into the system journal, and a cut id names no event.

## Consequences

- An exit code or a file change nested more than 4 deep is not seen.
- An empty (`null`) `multi` at the depth limit also counts as left out. The writer never writes one.
- Many large logs at once make a look take long. With 100 hostile logs of 32 MiB, a small healthy log, last in order, was flagged after 24 s (lines of `1`) and 14 s (lines with 90,000 unknown keys) in a release build.
- While standard output is open and not read, no log is followed. If it is closed, flags go to the file only.
- The rules of every unfinished run stay in memory until it ends or its folder is removed. With 100 unfinished logs that fill what the rules remember with long escaped names and commands, the analyzer held about 140 MB, some 1.4 MB a run, in a release build. The number of runs has no limit.
- A log that is cut back and grows past what was read between two looks is not noticed.
- A file swapped for a named pipe between the check and the opening would make the follower wait.
- `flags.jsonl` is not synced. If a power loss leaves it without its first line, for example filled with zero bytes, it is left alone and its run is no longer followed, with one message on standard error.
- Revisit: a real agent nests `multi` deeper than 4; raise `MAX_MULTI_DEPTH` in `crates/atif/src/read.rs` and measure again.
- Revisit: flags come late with many large logs; lower `TURN` or share the time between logs in `crates/analyzer/src/follow.rs`.
- Changing the form of `flags.jsonl` later needs a new format number.

Edit (2027-01-01): A log that was gone at a look, or whose device, inode number or creation time changed, is also read again from its start, with fresh rules. The creation time tells apart a new file that got the inode number of a removed one, as ext4 often does; where a file system keeps none, or both files were made within one step of its clock, such a file is read on from the old place. A flag that was printed is not printed again. The writer does not swap the file of a log it is writing; this is for a log that is replaced, or removed and written again. Rejected: comparing digests of the bytes already read, to notice a file that was written anew in place: about a hundred lines and more reads for a case no program here makes, which stays unnoticed unless the log got shorter.

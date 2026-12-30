# 173. Old logs are removed by age and total size, and only ended ones

Status: proposed, 2026-12-30.

## Context

- The writer keeps one folder for each run in a folder of logs, `LOGS`, with `log.atif-e.jsonl` and later `flags.jsonl` in it (ADR 0162).
- Without a limit the logs grow for ever. Removing them is deleting files, so a mistake costs data.

## Decision

- `harbormaster-atif-writer clean LOGS` removes old logs once. The same function takes the time and the limits as arguments.
- A log is ended if its last whole line, looked for in its last 1 MiB, is the event `end` of the trajectory named after its folder, or if it has not changed for two days.
- Ended logs that last changed more than 14 days ago are removed, then the oldest until the ended logs and their flags have at most 1 GiB together. A log that is not ended is neither removed nor counted.
- A log dated in the future counts as changed now. Among logs of the same age, the first by name goes first.
- Only `flags.jsonl` and `log.atif-e.jsonl` are deleted, in that order, then the folder if that left it empty. A log or run folder that is a link or not of the right kind is left alone.
- `LOGS` and each run folder must be real folders that their group and everybody cannot write to. `LOGS` is refused otherwise, also when given as `link/`; such a run folder is left alone.
- A failure with one log does not stop the others. The first error is returned, and the command exits with code 2.
- If the list of folders cannot be read to its end, nothing is removed.
- What is already gone is not a failure and counts as removed, so two runs at once remove no more than one. After a failed removal, only the files still there keep counting.
- A log whose time of change is no longer the listed one just before its removal stays, and no longer counts.
- A log that cannot be removed still counts towards 1 GiB.
- A run folder is made with mode 0700. Its name must be a plain file name.
- On Windows `clean` and `follow` are refused; `convert` works.

## Rejected

These are the author's own or come from the design's own review; no public source gives them.

- Counting logs that are not ended towards 1 GiB: ended logs would be removed early to make up for running ones, which cannot be removed.
- Not counting a log that cannot be removed: the logs would then use more than 1 GiB.
- Counting the age of a quiet log from the moment it counts as ended, two days after its last change: two rules for one age.
- Removing the whole run folder: it would delete files that are not ours.
- A lock so that only one cleaner runs: not needed when what is gone counts as removed.
- Checking who owns a folder: the standard library cannot say who the current user is, and this would need a dependency or code for one system only.
- Reading a whole log to find its last line: a log can have 32 MiB, and the line that ends a run is short.

## Consequences

- A folder of another user that only that user can write to passes the check.
- Between a check and the removal, someone who can write to these folders, that is the same user, could write to the log or put something else in place.
- A program killed between removing the two files leaves the log without its flags.
- A run folder left empty by a program killed at the wrong moment is not removed.
- A run that printed nothing for two days while the writer still follows it counts as ended. It is removed only if it is also over a limit.
- A later flags file does not make a log younger.
- A log that cannot be removed can cause a newer one to be removed in its place.
  Revisit: 14 days or 1 GiB proves too little or too much in use; change `MAX_LOG_AGE` or `MAX_LOG_BYTES` in `crates/atif-writer/src/clean.rs`. Cheap to change, but removed logs do not come back.

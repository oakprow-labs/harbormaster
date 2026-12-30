# 175. One writer follows every run, and a lock file keeps out a second

Status: proposed, 2026-12-30.

## Context
The library could follow one run. A command has to follow all of them, survive being killed, and keep one broken run from stopping the others. Following relies on there being only one writer.

## Decision
- `follow STREAMS LOGS` looks once a second. Each folder in STREAMS with `about.json` gets its own follower, which is dropped when its folder is gone.
- A run whose log is ended is remembered by name and not looked at again while its folder is there, so its log is not read or synced again, and a log that was removed is not written anew. A folder that is gone is forgotten. After a restart each kept run is looked at once.
- The writer holds a lock on `LOGS/follow.lock` (mode 0600, the standard library's file lock) for as long as it runs. The system frees it however the program ends.
- STREAMS and LOGS are refused as `clean` refuses LOGS, and also if they are the same folder or one lies in the other. A refusal after the start stops all work until it is gone.
- A run that fails is tried again after 10 seconds, or at once if its folder is gone or the clock went back. Each different message is said once, at most 8 for a run or for the folders.
- The rules of `clean` run at the first look, after the runs, and then once an hour.
- Raw output is removed with its log, at that hourly clean, with `remove_run` and only for ended runs. First the raw files of runs whose log last changed more than 14 days ago (`MAX_LOG_AGE`, the age at which the log goes; a time in the future counts as now). Then the logs are cleaned. Then the raw files of runs whose log is no longer there, removed by size or by somebody. In this order a stop in between does not leave old raw output from which the next start would write a removed log anew.
- A removal that fails is said once and tried again at the next clean, and stops nothing else. Until it works, the log of that run does not go by age; it can still go by size.

## Rejected
- A lock file that holds a process id and is removed at the end: a killed writer would leave it behind.
- Ending the program on the first error of a run: the other runs would stop.
- Saying every failed try: a full disk would fill the service log every 10 seconds.
- Following each run in its own thread: one look a second in one thread is enough, and nothing has to be shared.
- Looking at an ended run again at every look: its log is read and synced each second, and a removed log is written anew at once.
- Keeping the names of ended runs in a file: one look at each after a restart finds the same, and a file can disagree with the folders.
- Cleaning the logs before the raw files: a stop in between leaves old raw output, from which the next start writes the removed log anew.
- Another age for raw output than for logs, or keeping raw output until the waker removes it: the raw output has secrets in it, and it is kept to check its log.

These alternatives are the author's own.

## Consequences
- Two writers with different LOGS folders on one STREAMS are not kept out. One can remove a stream that the other still reads, but only with the hourly removal: of a run that has ended for it, once its log is older than 14 days or gone.
- Removing `follow.lock` while a writer runs lets a second one start.
- The hourly clean can remove the log of a run that is still followed, if that log has not changed for 14 days, or for two days when the logs pass 1 GiB. The log is written anew from the raw stream when the run ends; until then it is missing from LOGS.
- A run that failed once and whose raw folder then goes before the next try gets no `end`; `clean` treats its log as ended after two days.
- An error that goes away and comes back is not said again.
- If the raw files of an ended run cannot be removed and its log goes by size or by hand, they stay, and a later start writes the log anew if the stream is still among them.
- A log that goes by size after its raw files were looked at leaves a small window: a stop before those are removed, and the next start writes the log anew. The same happens to a log that `clean` or somebody removes if the writer starts again before its next hourly clean.
- A run that is going, broken or left alone is never touched by the removal. A run that is left alone keeps its raw output until the waker's limits push it out (ADR 0167). The log of a broken run can still go by age, and is then written anew once the run works again.
- Nothing removes raw output by age while no writer runs; the `clean` command removes logs only. So secrets in it can stay on the disk longer than 14 days, readable only by the same user.
- A folder that is removed and made again under the same name between two looks is not seen as new.
- Revisit: if several STREAMS or LOGS setups on one machine become usual; a second lock in STREAMS would be added in `watch.rs`.
- Revisit: raw output is wanted for a shorter or longer time than the log; give it an age of its own in `watch.rs`. Cheap to reverse.

Edit (2026-12-30): since PR 177 the hourly clean of `follow` leaves out the logs of the runs it still follows, broken and left-alone runs included. So it no longer removes the log of a followed run, and the log of a broken run no longer goes by age. See ADR 0177.

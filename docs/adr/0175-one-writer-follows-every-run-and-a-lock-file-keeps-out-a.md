# 175. One writer follows every run, and a lock file keeps out a second

Status: proposed, 2026-12-30.

## Context
The library could follow one run. A command has to follow all of them, survive being killed, and keep one broken run from stopping the others. Following relies on there being only one writer.

## Decision
- `follow STREAMS LOGS` looks once a second. Each folder in STREAMS with `about.json` gets its own follower, which is dropped when the run has ended or its folder is gone.
- The writer holds a lock on `LOGS/follow.lock` (mode 0600, the standard library's file lock) for as long as it runs. The system frees it however the program ends.
- STREAMS and LOGS are refused as `clean` refuses LOGS, and also if they are the same folder or one lies in the other. A refusal after the start stops all work until it is gone.
- A run that fails is tried again after 10 seconds, or at once if its folder is gone or the clock went back. Each different message is said once, at most 8 for a run or for the folders.
- The rules of `clean` run at the first look, after the runs, and then once an hour.

## Rejected
- A lock file that holds a process id and is removed at the end: a killed writer would leave it behind.
- Ending the program on the first error of a run: the other runs would stop.
- Saying every failed try: a full disk would fill the service log every 10 seconds.
- Following each run in its own thread: one look a second in one thread is enough, and nothing has to be shared.

These alternatives are the author's own.

## Consequences
- Two writers with different LOGS folders on one STREAMS are not kept out. One could remove a stream that the other still reads.
- Removing `follow.lock` while a writer runs lets a second one start.
- The hourly clean can remove the log of a run that is still followed, if that log has not changed for 14 days, or for two days when the logs pass 1 GiB. The log is written anew from the raw stream when the run ends; until then it is missing from LOGS.
- A run that failed once and whose raw folder then goes before the next try gets no `end`; `clean` treats its log as ended after two days.
- An error that goes away and comes back is not said again.
- A run whose files cannot be removed after its log has ended is settled again every 10 seconds, which writes the log over itself and so puts off its removal by age.
- Revisit: if several STREAMS or LOGS setups on one machine become usual; a second lock in STREAMS would be added in `watch.rs`.

Edit (2026-12-30): following a run removes nothing (ADR 0174). So a second writer on one STREAMS cannot remove a stream that the first still reads, and no run is settled again because its files cannot be removed.

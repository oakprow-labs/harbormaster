# 0089. Long reads on Turso run on threads of the store's own

Status: proposed, 2026-12-25. Changes how ADR 0018 runs a read, and adds to ADR 0063.

## Context
In a 12-hour load run on Turso, plain and MVCC, one long read (a search of a big board, a long list, a backup) held up most other requests until it ended. The bigger the board grew, the longer they waited. On Postgres this did not happen, and nothing was lost.

Two things together cause it:

1. **Turso does all the work of a statement inside one poll.** On Unix [a read of the file is done when the call returns](https://docs.rs/crate/turso_core/0.9.0-pre.10/source/io/unix.rs), so nothing in a scan ever waits. A search, a list of notes and a backup are sorted too, so nearly all of their work comes before the first row.
2. **tokio does not replace a worker that is busy in a poll.** The worker that waits for the network takes the first request itself. If that was the only one, [it wakes no other worker on purpose](https://docs.rs/crate/tokio/1.54.2/source/src/runtime/scheduler/multi_thread/worker.rs) (`transition_from_parked`). Until its poll ends, nobody looks at the network, although the other workers are idle.

What each experiment on the old code showed (release build, 80 MiB board, 8 processors, 10 clients):

| Suspect | Experiment | Result |
|---|---|---|
| The query keeps its thread | Count the polls of a search | 67 ms in one poll, plain and MVCC |
| A lock or a connection that all share | Short reads on threads of their own during searches of about 65 ms, no server | worst `get_task` 2.1 ms: not the cause |
| Writes wait for the reader | The same with writes | worst write 30 ms plain, 5 ms MVCC, none waited for a search to end: not the cause |
| Nobody watches the network | The server, with another thread that starts an empty task each millisecond | `get_task` p95 falls from 61 to 0.3 ms: **the cause** |
| The request handling | A small TCP server without a database that computes for 300 ms in one poll | the others wait 293 ms at p95: any long poll does it |

## Decision
- **A read that takes longer the more the board holds runs on a thread of the store's own**, with a connection of its own: both searches, the lists, `count_notes` and `snapshot`. Its future only waits for the answer. This is in `TursoStore`, so every user of crewlog has it, with a runtime of one thread, inside another runtime, or with no runtime at all.
- **Searches and backups have their threads, and lists and counts have others.** Every search and backup goes through all notes. Most lists and counts are short, and much depends on them: the dashboard and `task_claim` send lists, and the check in the runbook is a count that gives up after 2 seconds. So these never wait for a search. `list_notes` is the exception: there is no index on `notes.task`, so it goes through all notes too, and it shares the threads of the lists.
- **At most half as many threads of each kind as the machine has processors** (rounded up), **and at least two.** More reads of a kind wait in turn. With only one thread, one long read would hold up the next of its kind.
- **A thread starts when there is work and ends when nothing waits.** An idle store has none.
- **Dropping the future stops the read.** The read looks every 256 of Turso's instructions whether its caller has gone, with Turso's [progress handler](https://docs.rs/crate/turso/0.9.0-pre.10/source/src/connection.rs), and then closes its connection. That frees the thread and what the transaction held back. A read that has not started never does.
- **The connection is closed before the caller has the answer**, so a caller can still close the database, or run a checkpoint, straight after a read.
- **A panic of Turso in such a read is an error for its caller.** The server then answers with an error line, where it used to close the connection.
- **If the system gives no thread, the read runs where it was asked for**, as before.
- **The server writes a long list in turns of 64 KiB** and lets others go first in between. The reply to a search that matches everything took as long to write as the search itself, in one poll. The bytes on the wire are the same. A backup already went out in pieces.
- **Reads by id, all writes, checkpoints and `restore` run where they did.** No write rule, claim rule or retry changes, and Postgres is untouched.

No public name, no dependency and no file changes.

## Rejected
- **[`spawn_blocking`](https://docs.rs/tokio/1.54.2/tokio/task/fn.spawn_blocking.html).** It panics outside a tokio runtime. If the caller has filled the pool with work that waits for a read, both wait for ever. A runtime that shuts down waits for a read that has started, and up to 512 of them run at once.
- **[`block_in_place`](https://docs.rs/tokio/1.54.2/tokio/task/fn.block_in_place.html).** It panics on a runtime with one thread, and it needs a tokio feature that crewlog does not use.
- **Giving way between rows.** A sorted read does its work before the first row, so there is nowhere to give way.
- **Reading the board in pieces, by row number.** Each piece would still be one long poll on the caller's thread, and lists and searches would lose their one moment in time or need a transaction across the pieces, and a sort of our own.
- **A limit on long reads with a semaphore in the caller's future.** A caller that stops polling one read and waits for another could then wait for ever ([futurelock](https://rfd.shared.oxide.computer/rfd/0609)). Our queue moves on without being polled.
- **One queue for all long reads.** We had it first. As many searches as threads, which is one search on a machine with two processors, then held up every list and count until one of them ended (see "Tried").
- **Trying each read on the caller's thread first, for a fixed number of instructions.** A short list would then need no thread at all. But one instruction can copy a long note or compare it with a pattern, so a number of instructions is no limit in time, and a read that goes on starts again.
- **No limit.** Many searches at once would take every processor from the short requests, and gain nothing (see "Tried").
- **Keeping idle threads.** It would save about 35 µs on each such read.
- **Waking a worker from outside every millisecond.** It hides the fault, and a runtime with one thread has no other worker.
- **Sending a long list in several writes.** Small writes that wait for each other's acknowledgement can add 40 ms.

## Limits
- **A write and a checkpoint still run in one poll, with their flush to the disk**, so a slow disk holds up the others for the same reason. With each flush made 300 ms longer, `get_task` took 321 ms at the 95th percentile before this change and 289 ms after it. That is a change of its own, because it touches the path of every write.
- **As many long reads of one kind as there are threads for it still hold up others of that kind.** On a machine with up to four processors these are two, with eight they are four. So two slow searches there hold up other searches and backups, but no list, count, read by id or write. Several clients that list a big board without a pause can make a short list or count take about twice as long as before.
- **`list_notes` holds up other lists and counts for one scan**, about 18 ms on 25 MiB and 50 to 100 ms on 80 MiB. With three clients that ask for the notes of one task without a pause (80 MiB, 4 processors, release, plain), `list_tasks` took about 5 times as long as before at the median and about twice as long at the 95th percentile. The index that [ADR 0081](0081-notes-by-task.md) lists under Revisit would end the scan.
- **A stop waits at most 10 seconds for requests, as ADR 0046 says, also while searches run.** Before, many searches at once held up that clock too: eight searches of about 9 seconds kept the server for 13 to 14 seconds, and it exited 0. Now it stops after 10.7 seconds. The searches are still at work then, so the final checkpoint fails, the server exits 1, and the log files stay for the next start. Nothing is lost.
- **A scheduled checkpoint still fails while long reads overlap for more than about 0.6 seconds, and with few processors that now happens more easily.** Before, searches on every worker held up the checkpoint too, so it ran just after one of them ended. With 2 processors and three clients that search without a pause, 1 of 67 checkpoints failed before and 47 of 48 do now. With 8 processors it was 21 of 58 and is 26 of 56. With one such client, or with half a second between searches, almost none failed, before or after. A failed checkpoint loses nothing and is tried again at the next interval, but the log file grows until one succeeds. That needs a change of its own.
- A client that hangs up during a search is noticed only when the search ends, as before. Until then the search keeps its thread.
- A read looks whether its caller has gone only between Turso's instructions. Comparing one note with a pattern is one instruction, so a very long note with a very long pattern can take a while to stop.
- Every list, count and search pays for its thread, also on a small board: `count_notes` takes about 65 µs in place of 31 µs. On a busy machine the new thread waits for its turn, and the median of a list, count or search can be 1 to 2 ms in place of 0.03 to 0.1 ms. Reads by id and writes are unchanged.

## Tried
**Reads by id during a long read.** On Linux with 8 processors that other work shared, so single worst values also hold waits for the disk. Ten clients asked for one task about every 250 ms and one wrote a note, while one more client did one long read after the other. Each value is the time of a `get_task` in ms, 95th percentile and worst, each the higher of two runs of 15 s. "Before" is commit `ae0d9d6`. "After" was measured with one queue for all long reads. With two, the 95th percentile on 80 MiB (release), on 2 and on 8 processors, was 3 to 5 ms during searches, once 8, and 5 to 9 ms during two backups at once. On 25 MiB, with searches and lists filling all their threads, it was 3 to 13 ms, against 12 to 125 ms before.

| Board, build | Long read | Plain, before | Plain, after | MVCC, before | MVCC, after |
|---|---|---|---|---|---|
| 25 MiB, release | search (22 ms) | 40 / 164 | 2 / 114 | 3 / 35 | 2 / 5 |
| | backup (85 ms) | 5 / 74 | 2 / 8 | 12 / 44 | 2 / 18 |
| 80 MiB, release | search (70 ms) | 30 / 70 | 2 / 8 | 50 / 118 | 3 / 41 |
| | backup (0.3 s) | 60 / 131 | 2 / 8 | 73 / 241 | 2 / 18 |
| 25 MiB, debug | search (0.36 s) | 339 / 375 | 23 / 128 | 362 / 402 | 4 / 12 |
| | backup (0.7 s) | 227 / 309 | 3 / 11 | 258 / 374 | 4 / 54 |
| 80 MiB, debug | search (1.2 s) | 1122 / 1360 | 4 / 72 | 1190 / 1217 | 4 / 7 |
| | backup (2.3 s) | 706 / 901 | 4 / 8 | 804 / 1025 | 4 / 63 |

- Of the short requests sent during a read of over 40 ms, 2605 of 3593 were answered only when it ended before the change, and 9 of 5916 after it.
- On a board of 2 MiB a release build shows no difference beyond the noise. In a debug build the 95th percentile during searches fell from 6 to 10 ms to 2 to 4 ms.
- The long reads themselves take as long as before on 8 processors. On one processor a search now shares it with the requests that it used to hold up: one of 0.5 s took 0.8 to 1.4 s while five other clients worked.
- With nothing long running, `get_task` and `get_note` take 34 to 40 µs and a write 3 to 4 ms, before and after.

**Lists during long searches.** One client asked for the open tasks of a board of 25 MiB, one each for a count, the notes of a task and a task, and one wrote notes, each with a pause of 5 ms, while others searched without a pause. The server had only the processors named here. Each value is the time of the list in ms at the 95th percentile, plain / MVCC, the higher of two runs of 8 s (release build).

| Processors | At the same time | Before | One queue | Two queues |
|---|---|---|---|---|
| 1 | 1 slow search (0.5 s) | 996 / 977 | 487 / 485 | 10 / 29 |
| 2 | 1 slow search | 11 / 33 | 499 / 488 | 7 / 22 |
| 4 | 2 slow searches | 7 / 19 | 458 / 502 | 8 / 20 |
| 8 | 4 slow searches | 7 / 18 | 456 / 462 | 10 / 18 |
| 2 | 3 clients with short searches (10 to 20 ms) | 23 / 52 | 29 / 38 | 7 / 25 |
| 4 | 3 clients with short searches | 11 / 18 | 17 / 18 | 7 / 21 |
| 4 | 3 clients that list all tasks | 10 / 23 | 12 / 22 | 13 / 22 |

- With slow searches on 2, 4 and 8 processors, the worst value before the change was a whole search, 460 to 520 ms. With two queues it is 26 to 29 ms.
- Counts and the notes of a task behave in the same way.

**The rest:**
- **The number of threads**, with 16 clients that all search 25 MiB for something that every note has: 1 thread did 25 searches a second, 2 did 42, 4 did 56, 8 did 53 and 64 did 53. The old code did 38. `get_task` stayed at 1 to 4 ms at the 95th percentile with each number, against 105 ms before.
- **A read that was dropped** after 5 to 49 ms had let go of the database, checkpoint included, 2 to 21 ms later in the median and 52 ms at worst.
- **Checkpoints**, one each second on 80 MiB, plain and MVCC together, old and new code in turn, while clients searched for a word that many notes have (0.1 s each) and five others sent a short request every 250 ms:

| Processors | Clients that search | Failed before | Failed after |
|---|---|---|---|
| 2 | 1, without a pause | 0 of 72 | 1 of 71 |
| 2 | 3, without a pause | 1 of 67 | 47 of 48 |
| 2 | 2, every 0.5 s | 0 of 75 | 0 of 74 |
| 8 | 1, without a pause | 0 of 75 | 0 of 74 |
| 8 | 3, without a pause | 21 of 58 | 26 of 56 |
| 8 | 2, every 0.5 s | 0 of 76 | 0 of 76 |

- **A stop** during a search or a backup of 25 MiB exits 0 with empty logs, before and after, also if the client has gone. During eight searches at once it takes about twice as long as before (3 to 4 seconds against 1.4 to 1.8), because half as many run at a time.
- **Without threads:** with a limit that lets the server start no thread, every long read still gives its answer.

Revisit: run the writes and the checkpoint on a thread as well, so that a slow disk holds up nobody. If Turso gets file access that waits without holding the thread, or gives way by itself during a statement, this can go: it is private to `turso_store.rs` and `readers.rs`.

Edit (2026-12-25): every write, read by id and checkpoint on Turso now gives way once before it begins.
- **What was wrong.** Each of them runs in one poll, a write with its flush, so a caller of the library that made such calls in a loop with no other `await` never gave way. The timers and other tasks of its runtime could then stop, the timer of `checkpoint_every` among them, on plain WAL and on MVCC: always on a runtime with one thread, and on one with several when the loop was in a spawned task on the worker that watches the timers. The server's writes go through the writer queue, so they did not do this.
- **Now** every write of `TursoStore` (`restore` and each statement of `migrate` included), `get_task`, `get_note` and `checkpoint` call tokio's `yield_now` first, before they take a connection, a lock or a transaction. What the caller holds by then stays held, such as the lock file while a new MVCC database is made.
- **A write never gives way after its commit:** a caller with a timeout could then drop a write that is stored and never learn the result. So the writes that read by id to see why they changed nothing do that without a second pause. A write that is dropped at its pause stored nothing. An upgrade can now be cut off between two of its statements, which the next `migrate` completes (ADR 0062).
- **Cost** per write, median of five runs, release build: in memory 12.8 µs before and 13.2 µs after on a runtime with one thread, and 12.8 and 14.4 µs in a spawned task on two workers. A write to the disk takes about 2.9 ms (plain) or 2.7 ms (MVCC), before and after. A `get_task` takes 16 to 18 µs before and up to about 2 µs longer after: in memory and on the disk, on one thread and on two workers.
- **Cost on a busy runtime.** A call now waits for the tasks that are ready before it. With 32 tasks that each compute for 40 µs and then give way, the median write in memory went from about 12 µs to between 0.1 and 1.3 ms, up to a full round of the tasks that are ready. In a like test the mean `get_task` went from about 17 µs to between 22 µs and 1.3 ms, and its 99th percentile from about 25 µs to between 0.2 and 2.6 ms. The server pays this too. A claim from a client that does not say `shows_brief` reads the task and then writes, so it waits for both.
- **Scheduled checkpoints** can also fail while writes run without any pause, with no long read, on plain WAL and on MVCC. In a release build, one spawned task that wrote without a pause on two workers, with a checkpoint every second, saw 2 to 7 failures in 12 seconds, whether or not the checkpoint gave way first. On a runtime with one thread none failed, since the checkpoint gets its turn between two writes. A failed one is tried again at the next interval. Turso's own checkpoint still keeps the log at about 4 MB.
- **Rejected for now:** moving writes to a thread, as under Revisit. A slow disk still holds up the thread that writes, but a thread for writes changes the path of each of them and needs a rule for a write whose caller has gone.

Edit (2026-12-26): a checkpoint and the other work of a store now take turns, so a slow checkpoint refuses nothing. Writes wait for it, and in MVCC mode reads too, those on threads of the store's own included. A checkpoint now runs on a thread of the store's own too, in a set of threads that no read uses, one checkpoint of a store at a time, so the Decision's line on what runs where it did no longer holds for checkpoints. Under Limits, a checkpoint on plain WAL no longer fails because writes run without a pause. It still fails while long reads overlap, and in MVCC mode while reads or writes do.

Edit (2026-12-28): on Postgres long reads held up the other requests too, for the second reason under Context, so "On Postgres this did not happen" and "Postgres is untouched" are no longer true. sqlx took all rows that had arrived in one poll, and the store made its tasks and notes from them in one more. With 110,000 tasks, a list kept its worker for up to about half a second in a debug build. `PgStore` now takes the rows of its lists of tasks and notes, its search and its snapshot one by one and gives way after every 128. It needs no threads of its own for that: unlike Turso, Postgres does the scan and the sort in its own process.

Edit (2026-12-29): the server now sends a long list in several writes, which Rejected lists above. It writes the line in pieces of about 64 KiB as it makes them, so it no longer builds the whole line as one more copy of the list before the first byte goes out. The bytes on the wire are the same. The rows themselves are still in memory until the reply is written. Several writes bring back the delay that was the reason against them: Nagle's algorithm can hold back the small end of a write until the client has acknowledged what went before, and a client may wait about 40 ms before it does. So the server now turns the algorithm off (`TCP_NODELAY`) on every connection it accepts. Measured on Linux over loopback with an optimized build (opt-level 3), on a list of notes of about 680 KB: each value is the median of 30 replies on one connection, after 5 that were not counted. Three boards (75 notes of 9,000 bytes, 340 of 1,900, 1,400 of 400) were each read by a client in seven ways (1 to 32 KiB at a time, and 64 KiB with pauses), three times over. Without the option, 5 of these 63 medians were over 20 ms, the highest about 43 ms, and in 14 of the 63 at least one reply took over 20 ms. With it, no reply took over 4 ms. With one write for the whole line, as before this change, none took over 6 ms. For 75 notes read 4 KiB at a time the three medians were 41.1, 1.0 and 40.9 ms without the option, 0.7 ms each time with it, and 0.9 ms with one write. The delay does not come on every run, and an unoptimized build showed none with 680 notes of 910 bytes (about 18 ms with and without the option). No test measures a time; `an_accepted_stream_does_not_delay_small_writes` in `harbormaster/src/server.rs` checks that the option is set.

Edit (2026-12-29): `list_recent_notes` ([ADR 9001](9001-list-the-newest-notes-without-their-bodies.md)) is a list that goes through every note, and it runs on the threads of the searches and backups, so no other list or count waits for it.

Edit (2026-12-30): failure memory ([ADR 9007](9007-failure-memory.md)) follows the same rules. `get_failure` and `get_lesson` are reads by id that give way first, and its writes that read by id to see why they changed nothing do not give way again. `list_failures`, `list_failure_events` and `list_lessons` run on the threads of the lists.

Edit (2026-12-31): a backup now writes its rows to a temporary file while it reads them, on its thread for searches and backups, and lets that go before the first byte is sent ([ADR 9012](9012-a-backup-and-a-restore-go-row-by-row.md)). So it has its thread, and holds up a checkpoint, for the time of the read and the write together.

Edit (2027-01-01): on Turso `list_notes` searches the index `notes_last_by_task` for its task ([ADR 9004](9004-the-last-note-of-each-task.md)), so it no longer holds up other lists and counts for a scan of the whole table, as Limits says it does.

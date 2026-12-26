# 125. Checkpoints and other work on Turso take turns

Status: accepted, 2026-12-26. Adds to ADRs 0002, 0007, 0018, 0030 and 0089.

## Context
A TRUNCATE checkpoint holds Turso's write lock through its flushes. A write that starts meanwhile gets Busy at once, and the 8 attempts wait 635 ms in all. A slower checkpoint refused writes. In MVCC mode the checkpoint holds a lock that every new transaction needs, so it refused reads too. `WriterQueue` orders writes only, and the checkpoint does not go through it.

## Decision
- `TursoStore` has one private `tokio::sync::RwLock`. Each attempt of a write takes the shared side, `restore` and `migrate` included. In MVCC mode each attempt of a read does too, also the reads on threads of the store's own. A checkpoint takes the exclusive side.
- The lock is taken per attempt: never across a backoff sleep or the pause before a write (ADR 0089), and never twice on one path. A write that is dropped while it waits has stored nothing.
- Each attempt of a checkpoint waits, works and gives the turn back on a thread of the store's own. The lock [gives a waiting future its turn](https://docs.rs/tokio/1.54.2/source/src/sync/batch_semaphore.rs) before that future is polled again, so a `checkpoint()` future that its caller stopped polling, to await a write, held up that write and all later ones for ever. This is the hazard for which ADR 0089 rejected a semaphore in the caller's future. Dropping the future ends the wait. A checkpoint that Turso has begun usually runs to its end, since it can stop only where Turso hands control back.
- A store has one such thread, so its checkpoints run one at a time, in the order they came. A checkpoint whose future was dropped can still be in a flush, with the exclusive turn. At a stop the last checkpoint then found no turn in MVCC mode, used up its attempts and made the server exit 1.
- Reads and writes still take their turn in the caller's future. One that was given its turn and is not polled holds no other read or write up, but it does hold up a checkpoint.
- On plain WAL the checkpoint waits for its turn, at most 5 seconds per attempt, then counts the attempt as Busy. The lock [is fair](https://docs.rs/tokio/1.54.2/tokio/sync/struct.RwLock.html), so writes that arrive while it waits go after it. A write therefore waits for at most the writes ahead of the checkpoint, for no more than those 5 seconds, and then for one attempt of the checkpoint.
- Without the limit, a write future that has its turn and is not polled, while its task awaits another write, would stop that write and the checkpoint for ever. The limit and the figure of 5 seconds are the author's own.
- In MVCC mode the checkpoint only tries, and retries as before. A waiting checkpoint would make every new request wait behind a long search or backup.
- The store reads the journal mode when it opens, so a plain `open` of an MVCC database behaves as MVCC.

## Rejected
- **A `Mutex` around writes and checkpoints.** MVCC reads would still be refused, and if reads took it too they would wait for each other.
- **The checkpoint as a job of `WriterQueue`.** Programs that use the store directly would get nothing, MVCC reads would still be refused, and the checkpoint's retry pauses would hold up the queue.
- **A longer retry.** A slower disk outlasts any limit.
- **Passive checkpoints.** ADR 0002 point 5 rules them out, and the log file would not shrink.
- **Waiting for the turn in the caller's future** (author's own, tried first): the hazard above.
- **A task on the caller's runtime for each checkpoint** (author's own). A runtime that is not being driven would leave it, and its turn, where they are, and `checkpoint()` would need a runtime.
- **Only trying on plain WAL** (author's own). No request would ever queue, so no limit would be needed. But writes without a pause kept the checkpoint out: 3 failed checkpoints in 10 seconds, against none when it waits.
- **Waiting without a limit on plain WAL** (author's own): the deadlock above.
- **A second lock for checkpoints only** (author's own record). It does what one thread does, with one more lock to order against the first.

## Consequences
- A slow checkpoint makes requests wait and refuses none of this store's. A request also waits on a disk that used to be fast enough for a retry.
- A checkpoint waits for the one before it for as long as that takes, without a limit, as it does for its own flushes. So does a stop.
- On plain WAL one `checkpoint()` call can take about 40 seconds before it fails, if a write holds its turn for 5 seconds at each of the 8 attempts, and longer behind another checkpoint. This includes the checkpoint at shutdown.
- A checkpoint no longer holds up the thread that polls it. It costs a thread start when the store's checkpoint thread is idle.
- If the system gives no thread, a checkpoint runs on the thread that polls it. On plain WAL it can block that thread for up to 5 seconds per attempt, and a write on the same single-threaded runtime cannot go on meanwhile.
- Release build, shared Linux machine, before and after: idle write median 2.87 and 2.88 ms (plain), 2.67 and 2.67 ms (MVCC); idle `get_task` 18 and 18 µs (plain), 17 and 17 µs (MVCC).
- With one task writing without a pause and a checkpoint every 500 ms, 10 seconds: every plain checkpoint failed before (8), none after. In MVCC mode all 8 still failed in the last run.
- The same with each flush 300 ms slower: plain writes took 1.5 s in place of 0.3 s, since checkpoints now get through; MVCC checkpoints failed as before.
- The reliability tests with each flush 300 ms slower: 2 of 24 failed before on plain WAL and 3 on MVCC, none after.
- On plain WAL, reads do not take the lock.
- While `restore` runs, a checkpoint waits for it, and other writes of the same store wait behind the checkpoint, up to 5 seconds per attempt.
- Two stores on one file, in one program or two, do not share the lock. They still retry, and a slow checkpoint of one can refuse a write of the other.
- Writes still share one connection, so callers must serialise them (ADR 0018).
- With `?mvcc`, checkpoints still fail while reads or writes of the store overlap without a gap.
- Revisit: if MVCC logs grow under steady load, let a checkpoint that has failed several times in a row wait once, with the same limit; the change is in `checkpoint_attempt` in `turso_store.rs`. It is private and cheap to reverse.

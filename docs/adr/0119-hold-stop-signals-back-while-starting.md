# 119. Stop signals are held back until the server listens for them

Status: accepted, 2026-12-26. Adds to ADR 0077.

## Context
- A SIGINT or SIGTERM that arrived while the server installed its handlers could be lost. The server then ran on until it got a second one.
- There are two gaps, one after the other. `signal-hook-registry` 1.4.9, which tokio uses, [replaces the default action first and publishes its own afterwards](https://docs.rs/crate/signal-hook-registry/1.4.9/source/src/lib.rs); a signal in between does nothing. Then tokio 1.54.2 [enables the signal before it subscribes the listener](https://docs.rs/crate/tokio/1.54.2/source/src/signal/unix.rs); by reading, one in between has no receiver. Only the first gap was forced in a test.
- It also happened without forcing: 20 of 59,472 stops at random in about the first 5 ms, and 42 of 29,094 aimed at the moment where a signal stops killing the process. A second SIGTERM ended each of those servers with exit 0.
- A CI job once hung for 600 seconds in a test that stops servers during their start. Its log does not show whether this was the cause.

## Decision
- The server blocks SIGINT and SIGTERM before it starts the tokio runtime. Threads [inherit the mask](https://man7.org/linux/man-pages/man3/pthread_sigmask.3.html), so no thread can take a signal early. Once both listeners exist, the main thread unblocks them, and a signal that waited is delivered then.
- `main` builds the runtime itself, because `#[tokio::main]` starts the threads before the first line of `main` runs.
- `backup` and `restore` do not block anything: a signal ends them as before. The Windows signal code is unchanged.
- The two signals are unblocked whatever the parent had set. The server handles both, so one that a parent left blocked would otherwise never stop it.
- The call goes to `libc`, which was already in the lock file (MIT or Apache-2.0). It is one `unsafe` block in a module of its own. The `harbormaster` crate has `unsafe_code = "deny"` in place of the workspace's `forbid`, that module allows it, and the library half of the crate forbids it itself.
- The tests make the moment certain: a script traces the server, holds it at the system call that installs the handler, sends the signal and lets it go on. Another starts the server with the signal already waiting.
- The waits in `new_mvcc.rs` end after 60 seconds and print what is needed to find a hang.

## Rejected
The alternatives are the author's own; none was built.
- The `nix` crate, which has a safe call for this: a new package in the tree for one function.
- Sending the signal again in the test: it would hide the fault from the test and leave it in the server.
- Registering the handlers on a runtime without threads, before the real one starts: it could close the second gap, not the first.
- Restoring the mask the parent had set: a server started with SIGTERM blocked would never hear it.
- A test that only sends signals at random moments: fewer than one in 600 hit the old fault, even when aimed.

## Consequences
- From the block on, a stop signal is acted on, with exit 0. Before it, in the first moments of the process, the signal's default action still ends the program.
- A parent that starts the server with a signal ignored can still have it dropped before the block. That is the parent's choice.
- The runtime's own worker threads keep the two signals blocked; a thread that the main one starts after the unblock, such as the one that opens the database, does not. A child process would inherit the mask of the thread that starts it; the server starts none today.
- The two tests that hold the server at the system call run on Linux only. The one with a waiting signal runs on every Unix.
- Not proven: that this caused the CI hang.

Revisit: if `signal-hook-registry` and tokio close both gaps, or the standard library gets a safe call for the signal mask, remove `signal_mask.rs`, the direct `libc` dependency and the crate's own lint table. It is private to the program, so removing it is cheap.

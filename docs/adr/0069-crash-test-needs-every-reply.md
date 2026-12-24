# 0069. The crash test fails on a reply lost before the kill

Status: proposed, 2026-12-23. Adds to ADR 0039 and ADR 0061.

## Context
The reliability suite starts the server itself and runs on Windows since ADR 0061. Three weak points were left:
- The crash test's writer stopped quietly on any failed call. A server that hung, dropped or refused a reply passed, as long as it had acknowledged one note.
- The full-disk test took any failed call for the disk's error. A server that crashed, hung or dropped the connection on a full disk passed.
- The link that stands in for a network read with a 50 ms timeout and then went on reading. After a receive has timed out, Windows leaves the connection "in an indeterminate state" and it "should be closed" ([SO_RCVTIMEO](https://learn.microsoft.com/en-us/windows/win32/winsock/sol-socket-socket-options)). A lost byte there would look like a hung reply.

## Decision
- The crash test waits for one more acknowledgement before each kill. A call that fails first fails the test, with the reason. It also times one write. The kill then follows after 0, 1, 2, 3 or 4 quarters of that time, so that kills hit different moments of a write on a slow machine too.
- Two tests freeze and cut the link under the same writer and expect it to report a hung and a dropped reply.
- The full-disk test accepts only an error reply as a failed call.
- The restart and link tests say which failure they expect: a connection that ended, or a reply that never came.
- The link's reads have no timeout. A cut shuts its sockets down, and a connection that one side closes is closed on the other side too.

On Windows a shutdown does not wake a read that is already waiting (Rust's own [socket tests](https://github.com/rust-lang/rust/blob/1.100.1/library/std/src/net/tcp/tests.rs) skip that case there). The link is built not to need it: the shutdown ends the connection for the client and the server, and the waiting thread ends when they close.

## Rejected
- Treating a reply that is late at the kill as hung: a slow machine would fail the test.
- A fixed pause of 0 to 4 ms before the kill: where a write takes longer, most kills would land before the commit.
- A fault switch in the server binary: test code in what users run.
- Non-blocking reads in the link: they poll, and writes on the same socket would stop blocking too.

## Limits
- A fault in the last write or so before a kill looks like the kill.
- The test does not check how the kills are spread. A pause that is off, after one unusually slow write, only moves that kill.
- `HM_CYCLE_MS` is now the least time between start and kill, not the exact time.

Revisit: if the kills have to hit one exact moment of a write, the server needs a hook for it.

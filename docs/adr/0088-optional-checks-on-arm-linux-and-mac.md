# 0088. Optional checks on Linux on Arm and on a Mac

Status: proposed, 2026-12-24; the two workflows need the owner's approval.

## Context
CI ran on x86-64 Linux and, as an option, on Windows ([ADR 0061](0061-windows.md)). Nobody had built or tested harbormaster on Linux on Arm or on a Mac with Apple silicon.

## Decision
- **`linux-arm.yml`** runs clippy, all tests and the doctests on [`ubuntu-24.04-arm`](https://docs.github.com/en/actions/reference/runners/github-hosted-runners), on pushes to `main` and on pull requests that change more than documentation.
  - Postgres is a service container, as in `ci.yml`. The [image](https://hub.docker.com/_/postgres/tags?name=19.0-alpine) has an arm64 build. One version, 19.0: the x86-64 jobs already compare 18.7 with 19.0.
  - The reliability tests run twice. With a Postgres URL they use Postgres in place of Turso, so a second step runs them without it. No other Linux job in CI runs them on Turso.
- **`macos.yml`** runs clippy, all tests with Turso, and the doctests on `macos-26`, which is [Apple silicon](https://docs.github.com/en/actions/reference/runners/github-hosted-runners). It runs only on pushes to `main` and on pull requests into `main`, because [at most 5 macOS jobs](https://docs.github.com/en/actions/reference/limits) run at once on most plans.
  - No Postgres there: the [runner](https://github.com/actions/runner-images/blob/main/images/macos/macos-26-arm64-Readme.md) has neither Postgres nor Docker.
- **Neither is required.** The gate does not wait for them, so a failure does not stop a merge. They are files of their own because `release.yml` publishes only if the whole `ci.yml` run succeeded.
- **Both stop after 30 minutes**, as the x86-64 test jobs do. Those took 2.7 minutes in the middle of 56 runs and 3.9 at most. The Windows job, the slowest, took 5.4 and 11.6 (35 runs).
- **This does not make Arm or the Mac supported.** x86-64 Linux stays the supported platform until the jobs have passed and the owner says so.
- `CONTRIBUTING.md` says what to use in place of `scripts/pg-local.sh` on Linux on Arm.

## What we looked for
Nothing here was run on Arm or on a Mac. We read our code and tests, the locked dependencies, and Turso `0.9.0-pre.10`.

We found no certain fault, so no code changed:
- Linux on Arm uses the same 315 packages as x86-64 Linux. Those that use instructions not every Arm CPU has check for them when they run, and mark that code for the compiler.
- Our code has no `unsafe`, no byte-order or page-size code, and no Unix socket paths. The tests that need `/dev/full`, a file lease or a file name that is not UTF-8 are already limited to Linux.
- Clippy passes on the three crates that have Linux-only code when that code is left out, as it is on a Mac (tried on x86-64 Linux).
- Turso uses plain system calls here, not io_uring, and the same file lock on every Unix. Its own CI [tests on x86-64 Linux, a Mac and Windows](https://github.com/tursodatabase/turso/blob/v0.9.0-pre.10/.github/workflows/rust.yml), not on Linux on Arm.

What may still fail, and only a run can tell:
- **On a Mac:** tests that count on how Linux handles a client that does not read, a full queue of new connections, or loopback traffic while the clock stands still; and the one with 100 clients, which needs about 210 open files where a Mac often allows 256.
- **Full-disk tests on a Mac:** `sh` there counts `ulimit -f` in blocks of 1024 bytes, not 512, so their file size limit is twice as large. They still pass on x86-64 Linux with the limit counted that way.
- **On Linux on Arm:** we know of nothing in particular. An [open report](https://github.com/tursodatabase/turso/issues/9763) says that Turso opens no database file there. Its address starts with `file:`, and harbormaster cannot open such an address on x86-64 either, so the cause is probably the address.

## Limit: a power cut on a Mac
Turso flushes with [`fsync`](https://docs.rs/crate/turso_core/0.9.0-pre.10/source/io/unix.rs) unless `PRAGMA fullfsync` is set, as [SQLite does](https://github.com/tursodatabase/turso/issues/4760). Apple says that this [does not empty the drive's own cache](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/fsync.2.html), so a power cut could lose a note that was acknowledged. `kill -9` cannot. harbormaster does not set the pragma. We leave that to the owner: the pragma makes every write on a Mac slower, and nobody has measured by how much.

## Rejected
- Jobs inside `ci.yml`: an optional job there could still stop a release (ADR 0061).
- Requiring them at once: nobody knows yet how often they fail.
- Both Postgres versions on Arm: twice the jobs, to compare versions that are compared already.
- The Mac on every pull request: it would hold a scarce runner for changes that `linux-arm` mostly covers.
- `macos-latest`: it moves to a new system on GitHub's date, and the first failure after that would look like ours.
- Installing Postgres on the Mac with Homebrew: another download that can fail, for a server that `linux-arm` tests.

Revisit: after about two weeks without a failure except real faults, add `linux-arm` to the gate. That means moving the job into `ci.yml`, a small change that is easy to undo. The Mac job stays optional until a Mac is supported.

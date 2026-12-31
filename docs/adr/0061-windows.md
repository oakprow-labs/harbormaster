# 0061. Windows is checked in CI, and the server runs there in a terminal

Status: proposed, 2026-12-22; the workflow needs the owner's approval.

## Context
Nothing built or tested this workspace on Windows.

## Decision
- A separate workflow, `windows.yml`, builds, lints and tests on `windows-latest` with Turso, on pushes to `main` and on pull requests that change more than documentation.
- The gate does not wait for it, so a failure there does not block a merge.
- It is a separate file because `release.yml` publishes only if the whole `ci.yml` run succeeded.
- Postgres is not tested on Windows.
- The reliability suite starts the server directly, not through `sh`, so that its kill reaches the server on every system. The full-disk test needs `ulimit` and stays Unix-only.
- `.gitattributes` checks every text file out with LF line endings. With `core.autocrlf=true`, the usual Windows setting, `skill.rs` failed on CRLF.

On a PC:
- The server runs in an ordinary terminal window, not as a service ([WINDOWS.md](../WINDOWS.md)).
- Ctrl+C and Ctrl+Break stop it cleanly. Both handlers are registered before "listening" is printed; before this, Ctrl+C was registered only afterwards, and one sent in between killed the server. A second key press during the shutdown is ignored, as a second signal is on Unix.
- Closing the window, signing out or restarting counts as a crash.
- The main thread has a 1 MiB stack on Windows, against 8 MiB on a usual Linux. Measured on Linux with the debug binary under `ulimit -s`: start, 200 notes, a clean stop, and a restart after a kill all work at 1 MiB and down to 384 KiB, with the plain WAL and with MVCC. At 256 KiB the MVCC checkpoint overflows. So the server stays on the main thread; Windows itself is not measured.
- `turso://C:\path` and `turso://C:/path` are the forms. On Windows `turso:///C:/path` is refused with a message that shows the right one.

## Rejected
- Making the check required at once: nobody knows yet how often it fails.
- A job inside `ci.yml`: an optional job there could still stop a release.
- Building without testing: the risks are file locks, killed processes and shutdown, which only tests show.
- A clean stop when the window closes: more code for a case the log already covers, and Windows allows only a [few seconds](https://learn.microsoft.com/en-us/windows/console/handlerroutine) after a close.
- A Windows service or ready-made `.exe` files: a new tool, or a new kind of release.

Revisit: once the job has been green for a while, require it in the gate; that is a change to the workflows. A PC that has to host the server for good would want a service.

Edit (2026-12-23): the handlers are now registered before the database is opened, so a stop during the start is clean too ([ADR 0077](0077-stop-while-starting-and-windows-tools.md)). The database is now opened and upgraded on a thread of its own, not on the main thread. That thread has [2 MiB](https://doc.rust-lang.org/std/thread/index.html#stack-size) of stack by default; on Linux, with the debug binary, a start also works with 384 KiB there, plain and with MVCC.

Edit (2026-12-31): ready-made `.exe` files are no longer left out: the release workflow is to build them and put them on the release page ([ADR 0198](0198-programs-for-windows-and-linux-on-arm.md)). There is still no Windows service.

# 0077. A stop signal works while the server starts, and Windows needs Clang to build

Status: proposed, 2026-12-23. Adds to ADR 0046 and ADR 0061.

## Context
- The stop signals were registered just before "listening" was printed, after the database had been opened, locked and upgraded. On Postgres that can take 10 seconds or more. A signal in that time killed the process, so a normal stop looked like a crash.
- Turso opens its file with [calls that block](https://docs.rs/crate/turso_core/0.9.0-pre.10/source/io/unix.rs). While such a call waits, nothing else in the same task runs, so a signal that is only registered earlier is not acted on until the file is open.
- `WINDOWS.md` told the reader to install the C++ build tools and a Windows SDK. Read against the build scripts, that is not enough. `aegis`, a library that Turso uses, [asks for `clang-cl`](https://docs.rs/crate/aegis/0.9.22/source/build.rs), and the locked `cc` 1.15.0 then looks for `clang-cl.exe` [instead of `cl.exe`](https://docs.rs/cc/1.15.0/cc/struct.Build.html#method.prefer_clang_cl_over_msvc) and does not fall back to it. CI could not show this, because [its Windows image](https://github.com/actions/runner-images/blob/win25-vs2026/20261213.340/images/windows/Windows2025-VS2026-Readme.md) has Clang installed.

## Decision
- The signals (SIGINT and SIGTERM, Ctrl+C and Ctrl+Break on Windows) are registered before the database is opened. One that comes while the database is being opened, locked or upgraded ends the server at once with exit 0. What it cuts off is completed by the next start, as after a crash (ADR 0059), except on a new `?mvcc` database (see Limits).
- The database is opened on a [thread for blocking work](https://docs.rs/tokio/1.54.2/tokio/task/fn.spawn_blocking.html), so a slow file does not hold up the stop.
- It ends the process there instead of returning: a return would [wait](https://docs.rs/tokio/1.54.2/tokio/runtime/struct.Runtime.html#shutdown) for that thread.
- An error on opening a Turso database names the file. "Entity not found" alone did not say which path the server had been given.
- `WINDOWS.md` names the three parts of Visual Studio to install, Clang included, and says for each part of the page whether anyone has tried it.
- A Windows test runs the page's start commands as they stand, so they cannot go wrong unnoticed. Another presses Ctrl+C, on a console that belongs to the server alone: Ctrl+C [cannot be sent to one process group](https://learn.microsoft.com/en-us/windows/console/generateconsolectrlevent).

## Rejected
- Finishing the start first and then stopping: while the server waits for a lock, the key would seem dead for up to 10 seconds, and on a stuck file for as long as it is stuck.
- Opening the database in an ordinary task (`tokio::spawn`): with one worker thread, as on a machine with one CPU, the blocked open leaves no thread to notice the signal. The test failed that way.
- Leaving the signal's own effect until the server listens: it loses no data, but the exit status says "killed", and a supervisor may start the server again.
- Building `aegis` with Microsoft's compiler (`CC_PREFER_CLANG_CL_OVER_MSVC=0`): it saves an install, but no run of ours has built or tested it that way.
- Repairing the creation of `?mvcc` databases (see Limits) here: it changes how the store makes its file, and needs crash tests of its own.
- Creating the data folder in the server: a mistyped path would become a new, empty board.

## Limits
- **A new `?mvcc` database may not open again if its first start is cut off** before the server says "listening". Of 300 stops 2 to 32 ms after such a start, on Linux, 293 gave exit 0, and 114 of those left a file that the next two starts could not open. The errors are `Attempted to insert different page with same key` and `Missing MVCC metadata row for key persistent_tx_ts_max`. Deleting the three new files cured all 114. No confirmed write is lost, because no client could connect yet.
  - It is not caused by the stop: 38 of 100 kills (SIGKILL) did the same. The fault is in how the file is created ([ADR 0012](0012-turso-mvcc-opt-in.md)).
  - Not seen in 300 such stops on new plain files, nor in 400 on `?mvcc` databases on which a server had listened before.
  - Open, for a pull request of its own: create the database under another name, and give it its real name when it is complete.
- A key pressed before the program has registered the signals, in its first moments, still kills it. Nothing has been opened then.
- A stop that comes after the database is open and before "listening" is acted on when the address is bound, and is then a normal stop. That is a moment, unless the address is a host name that is slow to look up.
- The stop during a slow Turso open is tested on Linux only: the test holds the file with a [file lease](https://man7.org/linux/man-pages/man2/F_GETLEASE.2const.html). On Windows, CI covers a Postgres address that does not answer.
- That the three parts are enough has not been tried. A CI job without the other tools would show it; that is a change to the workflows.
- The Windows job does not run for a pull request that changes only documentation, so a mistake in the start commands shows at the next one that changes code.

Revisit: when `?mvcc` databases are created safely, when someone has followed the page on a PC, or when Turso no longer needs `clang-cl`.

Edit (2026-12-23): the first limit is closed by [ADR 0084](0084-new-mvcc-database-under-another-name.md). A new `?mvcc` database is made under another name and gets its own when it is complete, so the next start finishes what a stop or a kill cut off there too. It can still happen on an empty file made beforehand, and a file that an older version left damaged stays damaged; the error then says which files to delete.

Edit (2026-12-26): the server now holds SIGINT and SIGTERM back from just before it starts its threads until both are registered. Before, one that arrived while they were being registered could be lost, and the server ran on until it got a second. A signal in that time now ends the server with exit 0. The limit about a key pressed "in its first moments" is left only for the moment before that, where the signal still kills the program. Windows is unchanged.

# 190. Say which board the server serves, and take the port first

Status: accepted, 2027-01-01.

## Context
A server started from another folder, or whose database file was lost, made a new, empty board without saying so. A busy port was found only after the database had been opened or made.

## Decision
- Before `listening on ADDRESS`, which stays as it is, one line on standard error gives the version, whether the board was opened or made, the Turso path or the Postgres database and host, and the counts of tasks and notes.
- A board is new if it had neither a task table nor a note table before the upgrade.
- Each count stops at 100,000 and then reads "over 100000".
- The address is bound before the database is opened and listened on after it is ready.
- On Unix a missing Turso database file is made empty with mode 0600 before Turso fills it. A file that is there is never replaced or emptied by this step.
- The logs of a new or empty database get mode 0600 after Turso has opened and locked them, in MVCC mode after the mode is set. Until then they may belong to a running server whose database file was lost. So a start that is refused because the files are in use changes no mode, and no content that it did not change before.
- An MVCC database counts as new here as long as it holds no board. It has its header before its logs get their mode, so a start that is cut off in between is made good by the next one.
- A start line, not a wire request, carries all this.

## Rejected
- Listening before the database is ready: clients would wait on an open connection, and a check that only connects would call the server ready.
- Exact counts: their time grows with the board.
- Deciding "new" by whether the file existed: an empty file or an empty Postgres schema holds no board either. For the modes of MVCC logs it also left them with the usual mode for good after a start that was cut off.
- Setting the process umask: it needs `unsafe` and would not cover programs that use the library.
- Making, emptying or restricting the logs before Turso opens them: they would never have the usual mode, but an earlier form of this change did so and emptied the WAL of a running server whose database file had been moved away. The second server was refused, and the notes in the WAL were lost.
- Taking Turso's lock ourselves first: closing our handle would end a lock that Turso holds in the same process, and the code would depend on how Turso locks (the author's own reasoning).

## Consequences
- A program that takes the first line of the log for the address must look for `listening on`.
- Another user can no longer read a new Turso database without a change of mode.
- For a short moment the new logs have the usual mode, and after a start that is cut off in that moment they have it until the next start. No task or note is in them yet.
- A refused start can still leave what it left before: an empty database file, or the lock file of ADR 0084. If an empty file has taken the place of a lost MVCC database, Turso can write its first page into it before it finds the log in use.
- On Linux, two programs can bind one port while neither listens; the later one fails when it listens, after opening its database.
- Windows gives a new file the rights of its folder.
- Revisit: when someone needs a group to read new databases; add a setting where the files are made, in `crewlog`. Cheap to change.

Edit (2027-01-02): PR #PRNUM changes what the start line says of the place. It gives the path of a Turso file only if the path cannot hold a password; otherwise it says that the file's name looks like a database URL. It gives the Postgres database and host only if neither they nor the URL look as if they hold a part of a password; otherwise it says that the database is not named.

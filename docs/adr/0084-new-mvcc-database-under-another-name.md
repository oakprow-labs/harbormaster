# 0084. A new MVCC database is made under another name first

Status: proposed, 2026-12-23. Adds to ADR 0012 and closes a limit of ADR 0077.

## Context
A new `?mvcc` database could not be opened again if its first start was cut off, by a stop or by a kill (ADR 0077, Limits). The cause is in the steps in which Turso makes one. We read them in `0.9.0-pre.10`, the locked version:

- [`PRAGMA journal_mode = 'mvcc'`](https://docs.rs/crate/turso_core/0.9.0-pre.10/source/vdbe/execute.rs) writes the first page with the MVCC mark straight into the file, and makes the log after that. A cut here leaves a page that says "MVCC" and counts no pages. Turso [panics](https://docs.rs/crate/turso_core/0.9.0-pre.10/source/storage/page_cache.rs) on it.
- It then makes [a table of its own](https://docs.rs/crate/turso_core/0.9.0-pre.10/source/mvcc/database/mod.rs) in one commit and writes that table's only row in a second one. After a cut between the two, Turso reports that the row is missing. That failed start also changes the file.

We killed the server at each call it makes on a file or a lock during a first start (Linux). Before this change, 8 of 59 such cuts left a file that never opened again, all of them in these two states. No cut after the row was written did, and that includes every cut while harbormaster made its own tables: each upgrade step is safe to cut off (ADR 0059).

## Decision
`TursoStore::open_mvcc` makes a missing database like this:

1. It takes a lock on `<path>.unfinished.lock` and waits up to about 10 seconds for it. It removes unfinished files that an earlier start left, and looks again whether the database is there now.
2. It makes the database as `<path>.unfinished.db`, checkpoints it, closes it, and checks that both logs are empty. All of it is then in one file.
3. It flushes that file to the disk and gives it the name `<path>` with a [hard link](https://doc.rust-lang.org/std/fs/fn.hard_link.html). A link [never replaces a file](https://man7.org/linux/man-pages/man2/link.2.html) that is already there. On Unix it also flushes the folder, because a file's own flush [does not cover its name](https://man7.org/linux/man-pages/man2/fsync.2.html). If a folder cannot be flushed, the start goes on: the database is complete and has its name.
4. It removes the unfinished names, and the lock file last.

- **harbormaster's own tables are made after that, as before.** The finding above says that they need no protection of this kind.
- **If `<path>` is a symbolic link, all of this happens where the link leads**, also if no file is there yet. Turso puts the MVCC log beside [the file behind the link](https://docs.rs/crate/turso_core/0.9.0-pre.10/source/database.rs) but the WAL beside the link itself. So we look for both WALs, and Turso still gets the link: an earlier start may have left writes in the WAL beside it.
- **An existing database is not touched.** If no lock file lies beside it, not even a leftover is looked for.
- **A missing database whose `-wal` or `.db-log` file still holds data is refused** with `Error::Config`, which names the file. Until now Turso dropped such a WAL without a word, and refused such a log after it had made an empty database.
- **A file that an older version left damaged is kept.** The error says that it holds no notes or tasks and which three files to delete. It says so only if Turso calls the file damaged, the file has at most Turso's own two pages, and neither log holds a commit. A database that a server has used does not fit that: its tables are on later pages or in a log. A panic of Turso while it opens the file becomes this error too.
- Plain databases (without `?mvcc`) are made and opened as before.

## Rejected
- Renaming the finished file: a [rename replaces](https://doc.rust-lang.org/std/fs/fn.rename.html) a file that another program has made there in the meantime, and with it that program's notes.
- A rename, or making the file in place, where a file system has no hard links: it would bring back one of the two faults, unseen.
- Giving Turso the file behind a symbolic link in place of the link: it would no longer read the WAL that lies beside the link.
- Refusing a link that leads to no file yet: that is a normal way to set up a new database, and it worked.
- Fixed names without a lock: two servers that start together would work on the same unfinished files.
- A new name for each try: leftovers would pile up, and removing them by a pattern could remove the files of a server that is still at work.
- Deleting a damaged file and starting again: the server would delete a database on its own judgement.
- Looking for damage before Turso opens the file: a file that another server is making at that moment looks the same, and the error would advise deleting it.
- Making harbormaster's own tables under the unfinished name too: no cut there did any harm, and the store would have to know the schema step.

## Limits
- An empty file at `<path>` is filled in place, as before, so a cut can still damage it. The error above then says what to do.
- A new `?mvcc` database needs a file system with hard links. On Windows, [NTFS has them; exFAT and FAT32 do not](https://learn.microsoft.com/en-us/windows/win32/fileio/filesystem-functionality-comparison). An existing database does not need them.
- A new database behind a link to a name that is not UTF-8 is refused.
- After a creation that failed or was cut off, `<path>.unfinished.*` files can remain until a start that succeeds.
- On one of the two damaged states Turso also prints its own panic text to stderr, before our error.
- The rule that two MVCC databases in one folder must not share a file stem (ADR 0027) now also counts for a new one: the log of the other database makes it refuse.
- The first start takes about 10 ms longer in a debug build on Linux: medians of 83 and 85 ms before, 91 and 94 ms after. On a busier machine it was up to 22 ms.
- A power loss was not tested, nor a real file system without hard links: the refused link was simulated. Windows is covered by the same tests in its CI job, without the stop signal and the links.

## Tried
On Linux, with debug builds, the next start after a cut:

| Cut | Before | After |
|---|---|---|
| SIGKILL, spread over the first start | 13 of 150 failed | 0 of 500 failed |
| SIGTERM, spread over the first start | 10 of 100 failed | 0 of 400 failed |
| SIGKILL at each call on a file or a lock | 8 of 59 failed | 0 of 92 failed |

Behind a symbolic link to a file that did not exist yet, killed at each such call: 9 of 66 failed before, 0 of 94 after. Of 300 random kills and stops, 0 failed.

Four servers started at once on one new path, 300 times, half of them with one plain server among the four: each time exactly one served the database and the others said that it is locked. So did three at once on one new database, 60 times, two of them through a link and one directly.

Revisit: when Turso makes an MVCC database in one step that can be cut off, this can go; it is private to `new_mvcc.rs`, and no file format depends on it. If someone needs a file system without hard links, choose between the rename and the refusal again.

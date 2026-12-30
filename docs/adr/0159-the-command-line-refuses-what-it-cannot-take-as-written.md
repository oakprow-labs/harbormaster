# 159. The command line refuses what it cannot take as written

Status: accepted, 2026-12-29. Builds on [ADR 0063](0063-backup-file.md) and [ADR 0084](0084-new-mvcc-database-under-another-name.md).

## Context

The server ignored arguments after `<database-url> <address>`. An argument that was not UTF-8, or a closed error output, ended the program with a panic. A restore into a link to a database that did not exist yet failed. A repo name with a character that nobody sees looked like another name.

## Decision

- Arguments after `<database-url> <address>` print the usage and exit 2.
- The file arguments of `backup` and `restore` may be any bytes the system accepts. Any other argument that is not UTF-8 prints the usage and exits 2.
- A failed write of the usage, or of the line that says where the server listens, is ignored.
- `restore` into a link to a missing database makes the database where the link leads. It is refused beside a log of an older database there, or beside a `-wal` file next to the link.
- Through a link, the `<path>.restoring` directory and its lock lie beside the place the link leads to.
- The function that follows the links is a copy of the one in `crewlog`. The two must match.
- A repo name with a character that takes space and shows nothing is quoted, and the character is escaped.
- A connection that breaks while the backup request is sent is said to have broken.

## Rejected

All of these are the author's own.

- Keeping the extra arguments ignored. A mistake in a service file would go unseen.
- Reading every argument with replacement characters. A command could then act on another name than the one typed.
- Exporting the link function from `crewlog`. It would be new public API for a dozen lines.
- A limit of 100 blockers for each task in the backup reader. A board that restores today could no longer be backed up.
- Checking the repo limits by hand in `list-repos`. A negative value would make a real server look like something else, with no way to repair it.

## Consequences

- A service file with a stray argument no longer starts the server.
- A script that reads `list-repos` sees the quoted form for such names.
- The characters that show nothing are listed by hand, so the list may miss some.
- A link that leads to a file whose name is not UTF-8 cannot be restored into. The command fails.
- Nothing keeps the two copies of the link function equal but their comment.

Revisit: if service files in use pass extra arguments on purpose; the arm for three or more arguments in `main` would take them again, and is cheap to change.

Revisit: if the link function changes or gets a third user; exporting it from `crewlog` adds public API that is hard to take back.

# 208. Messages do not show a value that may hold a password

Status: accepted, 2027-01-02.

## Context

Errors quoted database URLs, arguments in the wrong place, and the driver's and Postgres's words about a login, with parts of passwords and other parts of the URL. `SECURITY.md` lists this as in scope. The server's start line also names where the board is.

## Decision

Two rules:

- Text about a refused or ended login or connection, and about a URL, user name or password that cannot be used, is ours. Postgres's words about a query stay.
- An argument or setting is quoted only if it has the form that belongs there.

For the first rule:

- A URL that cannot be parsed, and a connection that the server refuses at the start, give a fixed text. A refusal goes by SQLSTATE and carries the code, if the code is five ASCII letters or digits.
- A configuration error of sqlx gives a fixed text about the user or password.
- A database error with severity `FATAL` or `PANIC` gives the refusal text. Other errors keep their words, and the driver's words about a broken answer can quote what the server sent.

For the second rule:

- A URL's scheme, unknown option and schemeless text are never printed. Only the known option name `mvcc` is.
- A file name or path is replaced by a description if, ignoring case, it has `://`, `?`, `password=`, `%40`, `postgres:`, `postgresql:`, `turso:` or `sqlite:`, or an `@` after a `:`.
- harbormaster shows an address only if it has a `:` followed by a port number, and no `@ / ? =` or `%40`. The waker never shows a server address that it cannot read.
- The dashboard shows an address that it cannot read only if it is an IP address, a port number (digits only, up to 65535), or `localhost` or an IP address followed by `:` and a port number. Otherwise it names the first or the second argument.
- A bad limit is not shown if it has `: @ / ? =` or `%40`.
- An allowed range is shown only if it starts with an IP address and has only digits after the first `/`.
- The waker config does not show a key, session name or path that is not absolute if it has `: @ ? =` or `%40`.
- `set-repo-limit` with a number refuses an unlisted repo name that may hold a password. `none` is always allowed.
- If the waker fails and any argument looks like a URL, it gives a fixed reason.
- `PgStore::location` names no database, host or port if the URL has an `@` or `%40` after its first `/`, `?` or `#`, or if the database name, host or socket path may hold a password.
- The MCP server reads its argument without requiring UTF-8.
- Error variants and exit codes stay.

## Rejected

- Hiding every text of Postgres: it loses the table name and the reason, and changes the answer for a long id in `crewlog/tests/restore.rs`.
- Refusing file names with `:` or `@`: it breaks Windows paths and names with a time.
- A list of sqlx's URL options: it has to be checked at every upgrade.
- Masking the password inside the value: a malformed URL gives no reliable place to cut.
- Never quoting a dashboard address: a mistake such as `localhost:7878` is easier to fix when it is named (author's own).
- Exempting a Windows drive letter: `u:/secret@host` has the same shape as a drive path (author's own).
- A shared public helper in `crewlog`: it would add a public name. The three copies are compared by a test (author's own).

## Consequences

Some messages are less specific. What stays open:

- Board text is not filtered. A repo name with a password but without the marks can be stored and shown to agents.
- Postgres's words about a query name tables and schemas. A hostile server or pooler can put anything into an error or a login answer.
- A bare fragment given as a file, folder, Turso path or waker session is shown to the person who typed it. So is a single word as a limit, any `word:port` as a harbormaster address, and a password of only digits up to 65535 as a dashboard address.
- In the waker config a bare word is quoted, and an absolute path in `dir` or `program` is shown even with the marks.
- The URL on the command line is visible with `ps`. An agent inherits the waker's environment.
- A Turso database made from a mistyped URL leaves a file with that name.
- `TursoStore::open` and `open_mvcc`, called directly, name the path they were given.
- sqlx logs an unknown Postgres URL option with its value to a log subscriber that the calling program installs.

Revisit: if users cannot diagnose a failed open or a lost connection from the fixed texts, add codes to `refusal` (`pg_store.rs`) or reasons known not to repeat input to `without_path` (`db.rs`). This is cheap to reverse.

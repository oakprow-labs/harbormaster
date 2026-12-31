# 194. Lessons at claim are live only while a line in a file approves them

Status: proposed, 2026-12-31. Adds to [ADR 0164](0164-failure-memory.md).

## Context

ADR 0164 added lessons, their state and their two counts, but nothing showed a lesson to
whoever claimed a task, and there was no way to say that a proposed lesson should be shown.
There is no login on the server, so approving a lesson cannot be a request from a client.

## Decision

- A lesson is live only while its id and a hash of its current text are both in the file
  named by `HARBORMASTER_LESSONS` on the server host. The server reads the path from the
  environment when it starts, and reads the file on each request that asks for live
  lessons. An unset variable, a missing or unreadable file, a malformed line and a missing
  line all approve nothing. A line for another text, as after a lesson is edited, approves
  nothing.
- Each line is `<id> <hash>`, separated by white space, or one JSON object
  `{"id":"...","hash":"..."}` when the id contains white space or would not read back as
  a simple line (it starts with `#` or `{`). Comments start with `#` and blank lines are
  ignored. Removing the line retires the lesson.
- The hash is the lowercase hexadecimal SHA-256 of the UTF-8 text. `sha2` was already in
  `Cargo.lock` (through `sqlx`); it is a direct dependency of `harbormaster` with its
  default features off, so no package is downloaded and no new crate is added.
- `harbormaster approve-lesson <addr-or-database-url> <lesson-id>` prints the line to add,
  followed by a newline, and changes nothing. It reads the lesson from the running server
  by a new `get_lesson` request, or from a database URL when that is given instead of an
  address. With an older server it says to upgrade.
- A new `list_live_lessons` request takes `repo`, optional `paths` and optional `limit`
  (3 when left out), and gives the live lessons of that repo that match any of the paths,
  in id order. A lesson with no paths applies to the whole repo. Before replying, the
  server adds one to `times_shown` of each lesson it returns, in the writer queue. A limit
  below 0 is `invalid`.
- `harbormaster-mcp` asks for up to 3 live lessons for the claimed task's repository after
  the claim succeeds, and adds them to the `task_claim` reply as `lessons`, with the same
  fields as `list_lessons`. Tasks have no path list, so the request names the repo and all
  paths. A task with no repo gets `[]`. If the server is too old or the request fails or
  times out, the claim still stands and `lessons` is null, as `notes` is.
- No existing request or reply changes. A failure or lesson record still gives no
  permission and turns off no check; only the approval file makes a lesson live.

## Rejected

- An `approve_lesson` request or MCP tool: there is no login, so any client could approve
  its own lesson. The file is edited by a person on the server host.
- Having `harbormaster-mcp` read the file: on a second machine that is not the server host,
  and the approval belongs with the server.
- Counting a showing in the MCP program with a separate request per lesson: a lost reply or
  a second call would count differently, and a read followed by a write could count a
  lesson that was removed between them. The server counts the exact lessons it returns.
- Storing the approved state in `lessons.state` or a new column: removing a line must
  retire a lesson without a write to the board, and an old backup would need the approval
  too. Liveness stays in the file.
- Keeping the exact text in the file instead of a hash: `sha2` is already locked and gives
  a short line that does not put lesson text on the server host's approval file.
- Filtering `list_lessons` itself by the file: it is the board's list of all lessons, and
  an older server or a test without an approval file would lose it.

## Consequences

- Editing the file takes effect on the next claim; removing a line retires the lesson
  without changing its row or its counts. A lesson can become live again if its line is
  added back while its text is unchanged.
- The approval file is trusted only as much as the server host: anyone who can write it can
  approve a lesson, and the hash only keeps an edited lesson from matching an older line,
  not a malicious writer from hashing the edited text.
- A lesson with a matching line but another state, including `parked`, is still live. State
  remains informational until a later part changes it.
- An older server does not know `get_lesson` or `list_live_lessons`; a claim through a new
  `harbormaster-mcp` still works and has no lessons. An older `harbormaster-mcp` ignores the
  new server requests and its claim reply is unchanged.
- Reading the file on each live-lessons request is cheap for the small files expected; a
  very large file is read whole on every claim.

# Changelog

All notable changes to harbormaster. The four crates on crates.io (`crewlog`, `harbormaster`, `harbormaster-client` and `harbormaster-mcp`) share one version number and this one file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Version numbers follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html). Every release so far is an alpha, so any of them may break the API, the wire format or the file format.

**This file is written once per release, in the release's own pull request. Other pull requests do not change it, except to correct it**, so that open ones do not conflict with each other ([ADR 0075](docs/adr/0075-changelog-once-per-release.md)). Between releases the list under Unreleased can be behind; the link on its heading shows what has been merged since the last release.

Dates are the day of the release's tag, in UTC. Changes to docs, tests and CI are listed only if they matter to someone who uses harbormaster.

## [Unreleased]

## [0.2.0-alpha.2] - 2026-12-26

[Release notes](docs/release-0.2.0-alpha.2.md), with the upgrade steps, the known limits and what was not tested.

### Changed

- **Before you upgrade, stop every older server and make a backup.** `0.1.0-alpha.1` and `0.2.0-alpha.1` know neither the schema number nor the Postgres lock: they still open an upgraded database and write to it, without a warning. ([#76], [#79], [#81])
- **Breaking, licence:** open source: `harbormaster-client` under [Apache License 2.0](crates/client/LICENSE), everything else under [GNU AGPL, version 3 only](LICENSE). Earlier versions keep their licences. ([#110], [ADR 0110](docs/adr/0110-agpl-3-0-only-client-apache-2-0.md))
- **Breaking, `harbormaster-mcp`:** `task_create` needs `created_by`. That name and the `owner` of `task_claim` must be `machine/session`, for example `pc/alice`; `alice` alone is refused. ([#101])
- **Breaking, `harbormaster-mcp`:** `task_create`, `task_list` and `note_add` refuse an argument they do not know. Before, they ignored it. ([#101], [#104])
- **Breaking:** a task that has a brief is refused to a client that does not say that it shows the brief. `harbormaster-mcp` up to `0.2.0-alpha.1` is such a client. It still gets tasks without a brief. ([#100], [ADR 0078](docs/adr/0078-a-brief-goes-only-to-a-client-that-shows-it.md))
- **Breaking:** both backends refuse the character U+0000 in text to be stored, and new note and task ids over 1,024 bytes. Turso accepted both before. Rows already stored are not touched. ([#73])
- **Breaking, Postgres:** one server per database. A second server on the same tables waits 10 seconds, then exits 1. In Rust: `Db::hold`, `PgStore::hold` and `Error::NotHeld`. ([#76], [ADR 0058](docs/adr/0058-one-server-per-postgres-database.md))
- **Breaking, Postgres:** the server exits 1 if a write finds the database unreachable for 10 to 15 seconds; before, it stayed up. Run it under a supervisor, and do not put a pooler in transaction mode in between. ([#76])
- **Breaking, Rust:** `insert_note` and `insert_task` take the time as a last argument, in `Store`, `Db`, `TursoStore`, `PgStore` and `WriterQueue`. ([#81])
- **Breaking, Rust:** your own `Store` implementation needs five new methods: `create_task`, `insert_note_on_task`, `list_notes`, `snapshot` and `restore`. ([#96], [#98], [#102])
- **Breaking, Windows only:** `turso:///C:/...` and `sqlite:///C:/...` are refused. Write the path straight after the two slashes: `turso://C:\...`. ([#72])
- If you use the [Claude Code skill](skills/harbormaster/SKILL.md), copy it again, but only after the new `harbormaster-mcp` is installed. With the old skill, sessions use names that are now refused. ([#101], [#104])
- With `?mvcc` only: making a new database needs a file system with hard links, which exFAT and FAT32 do not have. If the database file is missing but its `-wal` or `.db-log` file still holds data, the server refuses to make a new one. ([#97])
- `migrate` does nothing on a current database, so it no longer makes a table again that was dropped by hand. On Postgres an upgrade is one transaction, and reads and writes wait while it runs. ([#79])
- `harbormaster-mcp`: a session whose claim came second is told to pick another open task at random, not to try again. An id that is on no task gives `there is no task t9`; before, `no task t9`. ([#100], [#107])

### Added

- **Tasks with instructions.** The new request `create_task` makes a task with a `brief` of up to 32,768 bytes, a `repo`, an `assignee` and the name of its maker. Sending it again is safe. The MCP tool `task_create` takes all of these, and `task_claim` hands the title, repo and brief to whoever claims the task. The assignee is only a label: anyone can claim the task. ([#98], [#99], [#100], [#101], [ADR 0071](docs/adr/0071-create-a-task-with-its-brief.md))
- The MCP tool `task_list` can filter by `repo` and by who a task is `for`. ([#101], [ADR 0080](docs/adr/0080-briefs-names-and-filters-in-the-mcp-tools.md))
- **Notes on a task.** Anyone can put a note on a task, for example a correction to its brief, and list the notes on it: `insert_note_on_task` and `list_notes`, in MCP `note_add` with `about` and the new tool `task_notes`. The reply to `task_claim` says if an earlier claim had run out (`taken_over`) and how many `notes` are on the task. ([#102], [#103], [#104], [ADR 0081](docs/adr/0081-notes-by-task.md))
- **Backup and restore.** `harbormaster backup` writes the whole board of a running server to one file, the same for Turso and Postgres. `harbormaster restore` puts it in an empty database, all of it or nothing. A restore raises the `version` of every unfinished task, so that claims from before it no longer count. ([#96], [ADR 0063](docs/adr/0063-backup-file.md))
- The database has a schema number, now 2, in a new table `schema_version`. The first start upgrades an older database and keeps every note and task. From this version on, a server that is older than its database changes nothing in it and exits 1. ([#79], [#81], [ADR 0059](docs/adr/0059-schema-number.md))
- The server records when it got each note, and when a task was made and last changed. A note written under a claim keeps its task. Replies, `harbormaster-client` and `harbormaster-mcp` show this; for older rows these are null. ([#81], [ADR 0062](docs/adr/0062-times-and-task-columns.md))
- An error reply can carry a `code`, a word for programs: `invalid`, `already_exists`, `brief_not_shown` or `no_such_task`. Sending the same request again will not help. [USAGE](docs/USAGE.md#refusals) says what each one means. In Rust: `Error::Refused`, in `crewlog` and in the client. ([#73], [#98], [#100], [#102], [ADR 0060](docs/adr/0060-refusal-codes-and-portable-text.md))
- `harbormaster-client` has the new requests (`create_task`, `insert_note_on_task`, `list_notes`), and `show_briefs`, which a program that claims tasks with a brief must call after each `connect`. ([#99], [#100], [#103])
- `harbormaster-client` can limit the size of a reply: `Client::set_reply_limit`. A longer reply gives `Error::ReplyTooLarge`. ([#74], [ADR 0064](docs/adr/0064-client-reply-limit.md))
- `harbormaster-dashboard`, a program that is not on crates.io: it serves a view-only web page of the tasks, on a loopback address only. The [guide](docs/DASHBOARD.md) says how to run it and read it from another machine. ([#75], [#86], [#87], [#88], [#89], [#90], [ADR 0079](docs/adr/0079-dashboard-page.md))
- A guide for [running the server on Windows](docs/WINDOWS.md), with what to install (building the server there needs Clang), and an optional CI check that runs the tests there, with Turso only. ([#72], [#85])
- A guide for [reaching the board from another machine through an SSH tunnel](docs/TUNNEL.md), with a trial script. ([#80])

### Fixed

- **A new `?mvcc` database now survives a first start that is cut off.** If the server was stopped or killed while it made the file, the file could be damaged and never open again. Now the next start makes it again. A file that an older version left damaged stays so: the error names the files to delete, and they hold no notes or tasks. Found in [#85], fixed in [#97]. ([ADR 0084](docs/adr/0084-new-mvcc-database-under-another-name.md))
- A stop while the database is being opened, locked or upgraded now ends the server with exit 0; before, the signal killed it. The next start finishes what was cut off. ([#85], [ADR 0077](docs/adr/0077-stop-while-starting-and-windows-tools.md))
- **A stop signal in the first moments of the server's start is no longer lost.** If SIGTERM or SIGINT came just while the server began to listen for it, the server started anyway and ran until a second signal. This happened in earlier versions too. We saw no data loss. ([#119], [ADR 0119](docs/adr/0119-hold-stop-signals-back-while-starting.md))
- A server that stops by itself, for example because another one has the database, first sends the replies in progress, for at most 5 seconds. Before, a client whose write was refused could see only a closed connection. ([#95])
- On Windows, the server stops cleanly also on Ctrl+Break and on a Ctrl+C sent right after it starts, and ignores a second key press while it stops. ([#72], [ADR 0061](docs/adr/0061-windows.md))
- A Turso database that cannot be opened is named in the error: `cannot open <path>: ...`. ([#85])
- **On Turso, one long read no longer holds up most other requests.** Before, a search of a big board, a long list or a backup did so until it ended. `crewlog` now runs such reads on threads of its own. On a machine with few processors that is searched without a pause, scheduled checkpoints now fail more often, and the log file grows until one succeeds. If a search or a backup is still running 10 seconds after a stop signal, the server stops then, and can exit 1 with the log files left for the next start. Nothing is lost. ([#108], [ADR 0089](docs/adr/0089-long-reads-on-their-own-threads.md))

## [0.2.0-alpha.1] - 2026-12-22

[Release notes](docs/release-0.2.0-alpha.1.md), with the upgrade steps and the runs made before the release.

### Added

- Tasks can be listed, marked done or failed, and released: `list_tasks`, `finish_task` and `release_task`. `harbormaster-mcp` has the tools `task_list`, `task_done`, `task_fail` and `task_release`. ([#48])
- A note can be tied to a claim (`insert_note_fenced`). It is refused once the claim is gone. ([#50])
- A granted claim, renewal or takeover says when it ends, in `lease_until`. ([#61])
- `harbormaster-mcp` starts without a running server, reconnects after a lost connection, and gives up after 5 seconds connecting and 30 seconds on a call. ([#43], [#66])
- Ctrl-C or `kill` stops the server cleanly: it finishes the writes in progress, checkpoints and exits 0. ([#55])
- A scheduled checkpoint that fails is reported on stderr. ([#56])
- Mesh use, experimental and without authentication: the server can listen on a private address for the peers named in `HARBORMASTER_ALLOW`. The [runbook](docs/RUNBOOK.md) has the steps. ([#47], [#54])

### Changed

- **Breaking, licence:** source available, under your choice of [PolyForm Small Business 1.0.0](https://github.com/oakprow-labs/harbormaster/blob/v0.2.0-alpha.1/LICENSE-SMALL-BUSINESS.md) or [PolyForm Noncommercial 1.0.0](https://github.com/oakprow-labs/harbormaster/blob/v0.2.0-alpha.1/LICENSE-NONCOMMERCIAL.md). `0.1.0-alpha.1` stays under [its own licence](https://github.com/oakprow-labs/harbormaster/blob/v0.1.0-alpha.1/LICENSE). ([#69])
- **Breaking:** every claim has an end: 900 seconds if you name no length, 8 hours at most. Before, `claim_task` without a `ttl` held a task for ever. ([#70])
- **Breaking:** only an open task can be claimed. ([#48], [#65])
- **Breaking:** renewing and taking over need the claim's `version`. A `0.1.0-alpha.1` client or `harbormaster-mcp` can do neither. ([#65])
- **Breaking:** the server closes the connection after a line that is not JSON. ([#64])
- If you use the [Claude Code skill](skills/harbormaster/SKILL.md), copy it again: the old one renews without a `version`. The new one also tells agents to pick a name no other session uses, and to release a claim they cannot finish. ([#48], [#50], [#65], [#67], [#70])
- **Breaking, Rust:** your own `Store` implementation needs the new methods and takes the `version` in its lease methods. ([#48], [#50], [#65])
- Rust: dropping `Server::serve` also closes the open connections. ([#55])
- Each crate depends on the exact same version of the others. ([#71])

### Removed

- **Breaking, Rust:** `claim_task`, from `Store`, `Db`, `WriterQueue` and the client. Call `claim_task_leased` and name a length. ([#70])

### Fixed

- `harbormaster-client` took any reply without an `error` as a successful write, and could take a reply that was cut off as an answer. ([#63])
- `harbormaster-mcp` left out fields that the MCP specification of 2026-07-28 requires, and accepted some requests that it says to refuse. ([#62])

## [0.1.0-alpha.1] - 2026-12-21

The first release, an experiment for people to try. It has no notes file; its [release page](https://github.com/oakprow-labs/harbormaster/releases/tag/v0.1.0-alpha.1) lists the pull requests. `0.1.0-rc.1` was a version number on `main` from 2026-12-20 that was never released; its changes are in this list.

### Added

- `crewlog`, the storage library: a `Store` trait for notes that are only ever added and for tasks that one owner claims by version, on an embedded Turso file (turso `0.9.0-pre.10`) or on Postgres. ([#1], [#3], [#5], [#8])
- Turso's MVCC mode, chosen when the database file is made (`turso://path?mvcc`). ([#11])
- Checkpoints that empty Turso's write-ahead log, once or on a schedule. ([#6], [#35])
- Note search for plain text, and a separate search with SQL `LIKE` patterns. ([#10])
- Claim leases: `claim_task_leased`, `renew_lease` and `reclaim_expired`. ([#22])
- `harbormaster`, the server: one JSON object per line over TCP, on a loopback address only. All writes go through one queue, and reads are answered while writes run. ([#7], [#12], [#20], [#37], [#38])
- `harbormaster-client`, an async Rust client for the server. ([#24], [#39])
- `harbormaster-mcp`, an MCP server on stdio with seven tools for notes and tasks. ([#25], [#40])
- A [Claude Code skill](skills/harbormaster/SKILL.md) that tells agents when to claim, renew and write notes. ([#26])
- A licence: Apache License 2.0 with Anti-Hypocrite Exclusion. ([#23])
- The four crates on crates.io. ([#33])

[Unreleased]: https://github.com/oakprow-labs/harbormaster/compare/v0.2.0-alpha.2...gpullela/dev
[0.2.0-alpha.2]: https://github.com/oakprow-labs/harbormaster/compare/v0.2.0-alpha.1...v0.2.0-alpha.2
[0.2.0-alpha.1]: https://github.com/oakprow-labs/harbormaster/compare/v0.1.0-alpha.1...v0.2.0-alpha.1
[0.1.0-alpha.1]: https://github.com/oakprow-labs/harbormaster/releases/tag/v0.1.0-alpha.1

[#1]: https://github.com/oakprow-labs/harbormaster/pull/1
[#3]: https://github.com/oakprow-labs/harbormaster/pull/3
[#5]: https://github.com/oakprow-labs/harbormaster/pull/5
[#6]: https://github.com/oakprow-labs/harbormaster/pull/6
[#7]: https://github.com/oakprow-labs/harbormaster/pull/7
[#8]: https://github.com/oakprow-labs/harbormaster/pull/8
[#10]: https://github.com/oakprow-labs/harbormaster/pull/10
[#11]: https://github.com/oakprow-labs/harbormaster/pull/11
[#12]: https://github.com/oakprow-labs/harbormaster/pull/12
[#20]: https://github.com/oakprow-labs/harbormaster/pull/20
[#22]: https://github.com/oakprow-labs/harbormaster/pull/22
[#23]: https://github.com/oakprow-labs/harbormaster/pull/23
[#24]: https://github.com/oakprow-labs/harbormaster/pull/24
[#25]: https://github.com/oakprow-labs/harbormaster/pull/25
[#26]: https://github.com/oakprow-labs/harbormaster/pull/26
[#33]: https://github.com/oakprow-labs/harbormaster/pull/33
[#35]: https://github.com/oakprow-labs/harbormaster/pull/35
[#37]: https://github.com/oakprow-labs/harbormaster/pull/37
[#38]: https://github.com/oakprow-labs/harbormaster/pull/38
[#39]: https://github.com/oakprow-labs/harbormaster/pull/39
[#40]: https://github.com/oakprow-labs/harbormaster/pull/40
[#43]: https://github.com/oakprow-labs/harbormaster/pull/43
[#47]: https://github.com/oakprow-labs/harbormaster/pull/47
[#48]: https://github.com/oakprow-labs/harbormaster/pull/48
[#50]: https://github.com/oakprow-labs/harbormaster/pull/50
[#54]: https://github.com/oakprow-labs/harbormaster/pull/54
[#55]: https://github.com/oakprow-labs/harbormaster/pull/55
[#56]: https://github.com/oakprow-labs/harbormaster/pull/56
[#61]: https://github.com/oakprow-labs/harbormaster/pull/61
[#62]: https://github.com/oakprow-labs/harbormaster/pull/62
[#63]: https://github.com/oakprow-labs/harbormaster/pull/63
[#64]: https://github.com/oakprow-labs/harbormaster/pull/64
[#65]: https://github.com/oakprow-labs/harbormaster/pull/65
[#66]: https://github.com/oakprow-labs/harbormaster/pull/66
[#67]: https://github.com/oakprow-labs/harbormaster/pull/67
[#69]: https://github.com/oakprow-labs/harbormaster/pull/69
[#70]: https://github.com/oakprow-labs/harbormaster/pull/70
[#71]: https://github.com/oakprow-labs/harbormaster/pull/71
[#72]: https://github.com/oakprow-labs/harbormaster/pull/72
[#73]: https://github.com/oakprow-labs/harbormaster/pull/73
[#74]: https://github.com/oakprow-labs/harbormaster/pull/74
[#75]: https://github.com/oakprow-labs/harbormaster/pull/75
[#76]: https://github.com/oakprow-labs/harbormaster/pull/76
[#79]: https://github.com/oakprow-labs/harbormaster/pull/79
[#80]: https://github.com/oakprow-labs/harbormaster/pull/80
[#81]: https://github.com/oakprow-labs/harbormaster/pull/81
[#85]: https://github.com/oakprow-labs/harbormaster/pull/85
[#86]: https://github.com/oakprow-labs/harbormaster/pull/86
[#87]: https://github.com/oakprow-labs/harbormaster/pull/87
[#88]: https://github.com/oakprow-labs/harbormaster/pull/88
[#89]: https://github.com/oakprow-labs/harbormaster/pull/89
[#90]: https://github.com/oakprow-labs/harbormaster/pull/90
[#95]: https://github.com/oakprow-labs/harbormaster/pull/95
[#96]: https://github.com/oakprow-labs/harbormaster/pull/96
[#97]: https://github.com/oakprow-labs/harbormaster/pull/97
[#98]: https://github.com/oakprow-labs/harbormaster/pull/98
[#99]: https://github.com/oakprow-labs/harbormaster/pull/99
[#100]: https://github.com/oakprow-labs/harbormaster/pull/100
[#101]: https://github.com/oakprow-labs/harbormaster/pull/101
[#102]: https://github.com/oakprow-labs/harbormaster/pull/102
[#103]: https://github.com/oakprow-labs/harbormaster/pull/103
[#104]: https://github.com/oakprow-labs/harbormaster/pull/104
[#107]: https://github.com/oakprow-labs/harbormaster/pull/107
[#108]: https://github.com/oakprow-labs/harbormaster/pull/108
[#110]: https://github.com/oakprow-labs/harbormaster/pull/110
[#119]: https://github.com/oakprow-labs/harbormaster/pull/119

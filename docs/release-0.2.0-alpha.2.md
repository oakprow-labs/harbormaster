# harbormaster 0.2.0-alpha.2

**Alpha. Not for production use.** It is meant for everyday use on one machine. The API, the wire format and the file format may still change, and will not be locked before `1.0.0-alpha` ([ADR 0054](adr/0054-release-order.md)). The server listens only on the same machine unless mesh use is turned on (`HARBORMASTER_ALLOW` with a private address). Mesh use is experimental and has no authentication. Built on turso `0.9.0-pre.10`, like both earlier alphas.

Crates: `crewlog`, `harbormaster`, `harbormaster-client`, `harbormaster-mcp`, each pinned to the exact same version of the others. `harbormaster-client` is licensed under `Apache-2.0` and everything else under `AGPL-3.0-only` ([licence](../README.md#licence)). The [changelog](../CHANGELOG.md) lists every change with its pull request.

## New since 0.2.0-alpha.1
- **Tasks with instructions.** A task can carry a brief, its full instructions, with a repository, an assignee and the name of its maker. Whoever claims the task gets the brief with the claim. `task_list` can show only the tasks of one repository or those meant for you.
- **Notes on a task.** Anyone can put a note on a task, for example a correction to its brief. Whoever takes a task over from a crashed session is told so, and how many notes to read.
- **Backup and restore.** `harbormaster backup` saves the whole board to one file while the server runs. `harbormaster restore` puts it in an empty database, Turso or Postgres, whichever it came from.
- **A view-only dashboard.** `harbormaster-dashboard` shows the tasks on a web page, on the server's own machine or through an SSH tunnel. It is not on crates.io; [DASHBOARD.md](DASHBOARD.md) says how to build it.
- **A check on Windows.** An optional CI job builds and tests harbormaster on Windows, with Turso only. [WINDOWS.md](WINDOWS.md) says what to install and what has been tried, and [TUNNEL.md](TUNNEL.md) how a Windows PC reaches a board on a Linux server.
- **One server per Postgres database.** A second one waits 10 seconds, then stops with an error.
- **A schema number.** The database says which version of its tables it has. From now on a server that is too old for a database refuses it and changes nothing.
- Notes and tasks carry the server's times, and a refusal carries a code word for programs ([USAGE.md](USAGE.md#refusals)).
- **Fixed:** a new `?mvcc` database could be damaged for good if its first start was cut off. Now the next start makes it again.
- **Fixed:** on Turso, one search of a big board, one long list or one backup held up most other requests until it ended. Now they are answered while it runs ([ADR 0089](adr/0089-long-reads-on-their-own-threads.md)).

## What breaks
- **Licence.** `AGPL-3.0-only`: if you share harbormaster, or a program that includes it, you must offer the source of that whole work under the AGPL, and if you change it and let people use your version over a network, you must offer them its source. `Apache-2.0` (`harbormaster-client`): you may use it in closed products; copies keep the licence and notices, and changed files say that they were changed.
- **No older version may open the database after the upgrade.** See [below](#why-no-older-version-may-open-the-database-afterwards).
- **Names in MCP.** `task_claim` and `task_create` take only names of the form `machine/session`, for example `pc/alice`. `task_create` now needs `created_by`.
- **MCP arguments.** `task_create`, `task_list` and `note_add` refuse an argument they do not know. Before, they ignored it.
- **An older `harbormaster-mcp` cannot claim a task that has a brief**, because it would not show the brief. A client of your own has to [say that it shows it](USAGE.md#claiming-a-task-that-has-a-brief).
- **Postgres:** a second server on the same database no longer runs. The server exits if a write finds Postgres unreachable for 10 to 15 seconds, so let a supervisor start it again. Do not put a pooler in transaction mode in between.
- **A new `harbormaster-mcp` on a `0.2.0-alpha.1` server** can still claim tasks. `task_create`, `task_notes` and `note_add` with `about` are refused, and the message says to upgrade the server.
- Text with the character U+0000, and new ids over 1,024 bytes, are refused. Turso accepted both before. What is stored already stays.
- **Windows:** `turso:///C:/...` is refused. Write `turso://C:\...`.
- **Rust:** `insert_note` and `insert_task` of the store and of `WriterQueue` take the time as a last argument. Your own `Store` implementation needs five new methods: `create_task`, `insert_note_on_task`, `list_notes`, `snapshot` and `restore`. The methods of `harbormaster-client` did not change.

## Upgrade from 0.2.0-alpha.1
1. **Stop everything:** all sessions, every `harbormaster-mcp`, and then every server on the database.
2. **Back up.** The old server does not know `harbormaster backup`, so use the database's own way. For Turso, copy the database with its `-wal` file and its `.db-log` file, those that exist. For Postgres, use `pg_dump`. The commands are in RUNBOOK.md under [Turso files](RUNBOOK.md#turso-files) and [Postgres dumps](RUNBOOK.md#postgres-dumps).
3. **Install** the new version on every machine that uses the board:

   ```
   cargo install --locked harbormaster@0.2.0-alpha.2 harbormaster-mcp@0.2.0-alpha.2
   ```

   If your service starts a copy in another place, such as `/usr/local/bin`, replace that copy too.
4. **Start the server.** It upgrades the database by itself and keeps every note and task. Check that it answers (change the address to your server's):

   ```
   printf '{"op":"count_notes"}\n' | timeout 2 nc 127.0.0.1 7878
   ```
5. **Copy the skill again**, if you use it: [`skills/harbormaster/SKILL.md`](../skills/harbormaster/SKILL.md) to `.claude/skills/harbormaster/` in each project. Do this only after step 3: with the new skill an older `harbormaster-mcp` writes notes that are on no task.
6. **Start the sessions**, and take a first backup the new way:

   ```
   harbormaster backup 127.0.0.1:7878 first.backup
   ```

**To go back**, stop the server, restore the backup from step 2 and install the old version again. What was written after the upgrade is then lost.

## Upgrade from 0.1.0-alpha.1
You do not need `0.2.0-alpha.1` in between. The steps are the same, with these additions:

1. Read [what broke in 0.2.0-alpha.1](release-0.2.0-alpha.1.md#what-breaks) first. It all applies to you as well, except the licence: for this version, see the licence line under [What breaks](#what-breaks).
2. In step 2, always copy all of the Turso files. `0.1.0-alpha.1` does not empty its logs when it stops, so the newest notes may be only in them.
3. After step 4, look for claims that never end. `0.1.0-alpha.1` could store such a claim, the upgrade does not change it, and nobody can take the task over. List the claimed tasks:

   ```
   printf '{"op":"list_tasks","state":"claimed"}\n' | timeout 2 nc 127.0.0.1 7878
   ```

   A task with `"lease_until":null`, or with an end years away, is one of these. Make sure that its holder has stopped, then end the claim with the `owner` and `version` from the list: `finish_task` if the work was done, `release_task` if not.

   ```
   {"op":"finish_task","id":"t1","owner":"oakprow","version":1,"outcome":"done"}
   {"op":"release_task","id":"t2","owner":"oakprow","version":1}
   ```

## Why no older version may open the database afterwards
The first start of this version adds columns to the tables and writes the schema number 2. This version and every later one read that number and refuse a database that is newer than they are. `0.1.0-alpha.1` and `0.2.0-alpha.1` came before the number. They open the upgraded database without an error or a warning, and work on it by the old rules:

- On Postgres they do not take the lock, so one can run beside the new server, with another clock for the claims.
- They hand out a task that has a brief without saying that there is one.
- What they write has no times, and a note written under a claim is not on its task.
- `0.1.0-alpha.1` can also claim a task that is finished, and make a claim that never ends.

Nothing stops them, so remove the old programs from every machine, or restore the backup from before the upgrade if you have to use one.

## Known limits
- **No authentication.** Whoever can reach the port can read and change the whole board, and ask for a backup of all of it. Notes, briefs and backup files are plain text, so put no secrets in them.
- **An assignee is only a label.** Anyone can claim the task.
- **Not in this version:** a limit on workers per repository, an addressee on a task, and links between tasks. They come in `0.2.0-alpha.3`.
- A brief cannot be changed. Put a correction on the task as a note.
- Nothing tells a session that a task is ready: it has to ask with `task_list`.
- Lists have no size limit, and the server holds a whole reply in memory while it builds it. A backup and a restore hold the whole board in memory.
- Stop every session before a restore. If one file is restored twice, a session that was left running in between is not always refused ([ADR 0063](adr/0063-backup-file.md)).
- A new `?mvcc` database needs a file system with hard links, which exFAT and FAT32 do not have.
- **Turso: `checkpoint failed: database busy after 8 attempts`.** A checkpoint moves what was written from the log beside the database (`-wal`, or `.db-log` with `?mvcc`) into the database file and empties the log. The server tries one every 60 seconds and one when it stops. While searches, lists, backups or writes keep the database busy, one can fail, and the server prints this. Nothing is lost. The log grows until a later checkpoint succeeds, and you need not do anything. With searches, lists or backups that never leave a gap, none succeeds until there is a gap; how large the log can get then was not measured. The [load run](#runs-before-the-release) shows how it went there.
- **Turso: a request can be refused with `database busy after 8 attempts`.** This happens if a checkpoint takes longer than about 0.6 seconds, for example on a slow disk. With `?mvcc` it can also happen to a read. The refused request changed nothing, so send it again. A refused claim is an error, not a lost race: the task can still be claimed. `0.2.0-alpha.1` does the same. Windows CI met this once, in a run where the disk was probably slow, in tests that try a checkpoint every second; the server tries one every 60. The next run of the same tests passed.
- **Rust programs that use the Turso store of `crewlog` directly:** a write runs on the thread that awaits it, without giving way. A task that writes in a loop with nothing else to await can keep tokio's timers from firing, including the one behind `checkpoint_every`. This can happen in a spawned task, and in any task on a runtime with one thread. The harbormaster server is not affected, because its writes go through a queue. Until this is fixed, call `tokio::task::yield_now().await` between such writes.
- The dashboard does not show notes, questions to a person, or a holder that went quiet.

## Not tested
- **Windows on a real PC.** The CI job runs on a machine of GitHub's. Nobody has followed WINDOWS.md yet, and closing the window, sleep, a restart and a power cut were not tried.
- **macOS.** No test runs there.
- **More than one machine.** The mesh was not tried. The SSH tunnel was tried with both ends on one Linux machine, and nothing of it on Windows.
- **The systemd units**, which were only checked with `systemd-analyze verify`, and the lines with `sudo`.
- **The dashboard in a browser.** Its pages were only fetched with `curl` and compared in tests.
- A power loss, a crash of Postgres itself, and a drive without hard links.
- How well agents follow the new text of the skill.

## Runs before the release
The upgrades from both alphas and a 12-hour load run, on December 25, 2026. Both used a debug build of commit `e3b90fcb` on one Linux machine with 8 processors, which was doing other work too. Both passed.

One fix to the server came after both runs: a stop signal in the first moments of its start could be lost ([#119](https://github.com/oakprow-labs/harbormaster/pull/119)). It was tested on its own, with about 176,000 stops during the start on Linux, and none was lost. The runs were not repeated with it.

### Upgrades
548 checks, none failed. `0.1.0-alpha.1` and `0.2.0-alpha.1` each filled a database on Turso, Turso with `?mvcc` and Postgres, and was stopped once cleanly and once by kill -9: 12 upgrades of about 430 notes and 61 tasks each. In all 12 the new server was also killed by kill -9 while it started, 9 to 13 times, before it listened. Afterwards every row was as the old server had shown it, with the new columns empty. Old claims behaved as before, the new requests worked, and a backup restored into another database was equal and refused the old claims.

### Load run
Three servers ran at the same time for 12 hours, on Turso, Turso with `?mvcc` and Postgres, with scripted clients, some of them through `harbormaster-mcp`. There were about 2 million requests. Each server was stopped or killed and started again more than 200 times in the first two thirds, and then ran for 4 hours without a restart. 955 backups were checked and 124 restores made into empty databases of all three kinds, 45 of them killed first and run again. A checkpoint was tried every 20 seconds, not every 60.

- **Found:** no violation. At the end each database, read without harbormaster, had the notes and tasks that the clients' record says it should: 57,000 to 71,000 notes and 9,400 to 10,500 tasks. Old claims were refused after every restore. Both Turso files passed SQLite's integrity check.
- **Messages from the server:** only the checkpoint one above, 81 times on Turso and 102 times with `?mvcc`. The files beside each Turso database never measured more than 3.1 MiB, and the logs were empty at the end.
- **Memory:** at most 323 MiB on Postgres and 219 MiB on Turso. It rose as the board grew. Open files and threads stayed level.

**Times as the board grew.** The Turso database files ended at 75 to 81 MiB. These are times of a debug build on a shared machine:

| | Turso | Turso `?mvcc` | Postgres |
|---|---|---|---|
| Backup, median near the end | 7.2 s | 6.1 s | 4.5 s |
| Backup, slowest | 32 s | 24 s | 19 s |
| Search, median near the end | 0.6 s | 0.6 s | 0.1 s |
| Search, slowest | 7.1 s | 8.1 s | 1.4 s |
| Count or list, slowest | 1.0 s | 2.7 s | 1.5 s |
| Claim through MCP, slowest | 0.8 s | 2.2 s | 0.3 s |
| Read by id, note or claim over the wire, slowest | 0.4 s | 0.3 s | 1.5 s |

In every hour, 99 of 100 reads by id, notes, claims and renewals over the wire took 34 ms or less.

**What these runs do not show:** how fast a release build is; more than 12 hours, or one server process for more than 4; bigger boards; how real agents behave; a power loss or a crash of the machine or of Postgres; anything on Windows or macOS, or across machines.

# harbormaster 0.2.0-alpha.3

**Alpha. Not for production use.** It is meant for everyday use on one machine. The API, the wire format and the file format may still change, and will not be locked before `1.0.0-alpha` ([ADR 0054](adr/0054-release-order.md)). The server listens only on the same machine unless mesh use is turned on (`HARBORMASTER_ALLOW` with a private address). Mesh use is experimental and has no authentication. Built on turso `0.9.0-pre.10`, like the earlier alphas.

Crates: `crewlog`, `harbormaster`, `harbormaster-client`, `harbormaster-mcp`, each pinned to the exact same version of the others. `harbormaster-client` is licensed under `Apache-2.0` and everything else under `AGPL-3.0-only` ([licence](../README.md#licence)). The [changelog](../CHANGELOG.md) lists every change with its pull request.

## New since 0.2.0-alpha.2
- **A limit on the claims of a repository.** `harbormaster set-repo-limit` says how many of its tasks may be claimed at once; 0 pauses it ([USAGE.md](USAGE.md#a-limit-on-the-claims-of-a-repo)).
- **A task for someone is kept for them.** Only the named machine or session can claim it, and `task_assign` hands it on.
- **Tasks that wait for other tasks.** Nobody can claim such a task until the others are done.
- **Cancel and reopen.** End a task that nobody is to do, or try a failed one again.
- **Ready-made programs.** The [release page](https://github.com/oakprow-labs/harbormaster/releases) has `harbormaster` and `harbormaster-mcp` for Linux x86-64 ([README](../README.md#install)).
- **A waker** can start an agent when the board has work for it ([WAKER.md](WAKER.md)).
- **Logs of agent runs**, and a flag for a run that keeps failing the same way ([ATIF.md](ATIF.md)).
- **Fixed:** on Turso, a slow checkpoint could make requests fail with `database busy after 8 attempts`.
- **Fixed:** on Postgres, a list of a big board or a backup could hold up other requests.

The waker, the two log programs and the dashboard are not on crates.io and not on the release page. Build them from this release:

```
cargo install --locked --git https://github.com/oakprow-labs/harbormaster --tag v0.2.0-alpha.3 harbormaster-dashboard harbormaster-waker harbormaster-atif-writer harbormaster-analyzer
```

The waker and the log programs are optional. **If you let the waker keep what agents print, that raw output holds their secrets, unmasked** ([ATIF.md](ATIF.md#the-raw-output)). Raw output and logs are deleted by age and size, so copy what you want to keep.

## What breaks
- **The database is upgraded, one way.** Its schema number goes from 2 to 6. `0.2.0-alpha.2` then refuses it, and its `restore` refuses a backup file written by this version. See [below](#why-no-older-version-may-open-the-database-afterwards).
- **An `assignee` now counts.** A task for `pc` can be claimed only by `pc` or `pc/...`, a task for `pc/alice` only by `pc/alice`. This holds for tasks already on the board. Whoever holds such a task now can still renew and finish it. If a task is for a session that will never come back, assign it to another name.
- **New task states,** `waiting` and `cancelled`. A client of your own has to accept them.
- **`harbormaster-mcp` reads lines of at most 1 MiB.** A longer one gets a parse error with id null, so a caller that waits for its id gets no answer.
- **Stricter command line.** Anything after the database URL and the address prints the usage and exits 2; before, it was ignored. So does an argument that is not UTF-8, except the file names of `backup` and `restore`. Look at your service files.
- **A request line that is not UTF-8** gets an error, and the connection closes.
- A restore gives failed tasks a new, much higher `version` too.
- **Postgres:** the first start makes an index, so the role of the server must own the `tasks` table.
- **Rust:** your own `Store` implementation needs six new methods: `remove_blocker`, `assign_task`, `cancel_task`, `reopen_task`, `set_repo_limit` and `list_repos`. In `harbormaster-client`, a reply cut off inside a character is `Error::Closed`, and a bad `lease_until` is `Error::Protocol`. A write through `WriterQueue` whose future is dropped while it waits in the queue is not made.
- **An older `harbormaster-mcp` on the new server** has none of the new tools. Upgrade it with the server. A new one on an older server is told to upgrade the server when it uses something new.

## Upgrade from 0.2.0-alpha.2
Keep this order.

1. **Stop the sessions**, every `harbormaster-mcp` and every other program that writes to the board. Leave the server running.
2. **Back up first,** with the old programs. With the set-up of the [RUNBOOK](RUNBOOK.md):

   ```
   sudo install -d -o harbormaster -g harbormaster -m 700 /var/backups/harbormaster
   sudo -u harbormaster harbormaster backup 127.0.0.1:7878 /var/backups/harbormaster/before-alpha.3.backup
   ```

   Change the address to your server's. Without that set-up, leave out `sudo` and choose your own path. The user who would run a restore has to be able to read the file.

   Go on only if it says `backed up ...`. Keep this file: it is the only way back, and a backup taken after the upgrade is not one.
3. **Stop every older server** on the database, and the dashboard. Check that none is left on any machine, and that no service starts one again.
4. **Install** the new version on every machine that uses the board:

   ```
   cargo install --locked harbormaster@0.2.0-alpha.3 harbormaster-mcp@0.2.0-alpha.3
   ```

   Or take the ready-made programs. If your service starts a copy in another place, such as `/usr/local/bin`, replace that copy too. If you use the [dashboard](DASHBOARD.md#1-install), build it again.
5. **Start the server.** It upgrades the database by itself and keeps every note and task. Check that it answers (change the address to your server's):

   ```
   printf '{"op":"count_notes"}\n' | timeout 2 nc 127.0.0.1 7878
   ```

   Look at the reply, not the exit status.
6. **Copy the skill again**, if you use it: [`skills/harbormaster/SKILL.md`](../skills/harbormaster/SKILL.md) to `.claude/skills/harbormaster/` in each project. Do this only after step 4: the new skill names tools that an older `harbormaster-mcp` does not have.
7. **Start the sessions**, and take a backup with the new version. Look at the tasks that have an `assignee`: each is now kept for that name.

**To go back**, what was written after the upgrade is lost:

1. Stop the sessions, every `harbormaster-mcp`, the waker, the dashboard and the server. Check that no service starts one of them again. `0.2.0-alpha.2` has no waker, and this one was not tried with an older server.
2. Install the old programs again on every machine:

   ```
   cargo install --locked harbormaster@0.2.0-alpha.2 harbormaster-mcp@0.2.0-alpha.2
   ```

   There are no ready-made programs of that version. Replace every copy in another place too, such as the server in `/usr/local/bin`. Copy [its skill](https://github.com/oakprow-labs/harbormaster/blob/v0.2.0-alpha.2/skills/harbormaster/SKILL.md) back. If you use the dashboard, build it again with `--tag v0.2.0-alpha.2`.
3. Move the upgraded database away, but do not delete it yet, and restore the backup from step 2 of the upgrade into a new, empty one. For Turso, move its `-wal` and `.db-log` files with it. The commands are in step 3 of [Restore in the RUNBOOK of 0.2.0-alpha.2](https://github.com/oakprow-labs/harbormaster/blob/v0.2.0-alpha.2/docs/RUNBOOK.md#restore), where `NAME` is `before-alpha.3`. **Skip its step 2:** the old server refuses the upgraded database, and the old `restore` refuses a backup taken with this version.
4. Start the old server on the new database, then the sessions. Claims from before the restore no longer count, but a task can still show as claimed by its old owner until the lease ends. To free it at once, see [Free a stuck claim](https://github.com/oakprow-labs/harbormaster/blob/v0.2.0-alpha.2/docs/RUNBOOK.md#free-a-stuck-claim), with the `version` that `list_tasks` shows now.

## Upgrade from 0.2.0-alpha.1 or 0.1.0-alpha.1
You do not need the versions in between. Read what broke in [0.2.0-alpha.1](release-0.2.0-alpha.1.md#what-breaks) (from `0.1.0-alpha.1`) and in [0.2.0-alpha.2](release-0.2.0-alpha.2.md#what-breaks). These versions have no `harbormaster backup`: follow the [steps of 0.2.0-alpha.2](release-0.2.0-alpha.2.md#upgrade-from-020-alpha1), installing `0.2.0-alpha.3` in place of `0.2.0-alpha.2`, and from `0.1.0-alpha.1` also the [additions for it](release-0.2.0-alpha.2.md#upgrade-from-010-alpha1). To go back to one of them, restore the copy or dump from before the upgrade with the database's own way, not with `harbormaster restore`.

## Why no older version may open the database afterwards
The first start of this version adds tables and an index and writes the schema number 6. `0.2.0-alpha.2` reads the number, changes nothing and exits 1:

```
this database has schema 6; this harbormaster knows up to 2; use a newer one
```

`0.1.0-alpha.1` and `0.2.0-alpha.1` came before the number. They open the upgraded database without an error or a warning, and work on it by the old rules: they ignore links, limits and addressees, and on Postgres do not take the lock. Nothing stops them, so remove the old programs from every machine.

An upgrade that is cut off loses nothing: the next start of this version finishes it.

## Known limits
- **No authentication.** Whoever can reach the port can read and change the whole board, under any name: claim, assign, cancel, reopen, unblock, change limits, ask for a backup. Nothing records who assigned, unblocked, cancelled or reopened a task, or changed a limit. Notes, briefs and backup files are plain text, so put no secrets in them.
- A link cannot be added after a task is made. A failed or cancelled blocker holds its tasks until it is reopened and done, or the link is removed.
- A brief cannot be changed. Put a correction on the task as a note.
- A task whose agent died while holding it starts nobody in the waker: free it with `task_assign` to that session once its lease has ended, or ping the session.
- A server started on a path with no database makes a new, empty board without a message, so give an absolute path.
- Nothing tells a session that a task is ready, unless you run the waker: it has to ask with `task_list`.
- The records of how a reopened task had ended can only be read in a backup file.
- The client library has no `set_repo_limit` or `list_repos`.
- The dashboard lists `waiting` and `cancelled` tasks under "Other". It does not show notes, questions to a person, or a holder that went quiet. On a very large board, for example 5,000 tasks that each wait for 100, the list is too long for it.
- Lists have no size limit. `task_list` and `note_search` return everything they find, which on a big board is more than an agent can read. The server holds everything a reply is made from in memory, and a backup and a restore hold the whole board.
- Stop every session before a restore. If one file is restored twice, a session that was left running in between is not always refused ([ADR 0063](adr/0063-backup-file.md)).
- A new `?mvcc` database needs a file system with hard links, which exFAT and FAT32 do not have.
- **Turso: `checkpoint failed: database busy after 8 attempts`.** A scheduled checkpoint can fail while searches, lists, backups or writes keep the database busy. Nothing is lost, and the log beside the database grows until a later one succeeds. A request that arrives during a checkpoint waits for it.
- **Waker:** Linux and macOS only, and used on Linux only. It cannot end a program that an agent moved out of its process group. There are [more](WAKER.md#known-limits).
- **Run logs:** the raw output is not masked, masking in the logs cannot find every secret, and the flags find accidents, not an agent that means to hide ([ATIF.md](ATIF.md#what-cannot-be-seen)). The flag counts 4 and 10 are first guesses.

## Not tested
- **The waker and the log programs in a long run.** The log programs have only run with a script in place of Claude Code. Neither has been used on macOS.
- **Windows on a real PC.** A CI job runs on a machine of GitHub's. Closing the window, sleep, a restart and a power cut were not tried.
- **macOS and Arm Linux** beyond optional CI jobs, which do not stop a change.
- **More than one machine.** The mesh was not tried.
- **A release build under load.** The runs below used debug builds.
- **The systemd units**, which were only checked with `systemd-analyze verify`, and the lines with `sudo`.
- **The dashboard in a browser.**
- A power loss, a crash of Postgres itself, and a drive without hard links.
- How well agents follow the new text of the skill, and the set-ups for other MCP clients.

## Runs before the release
All on one Linux machine, with scripted clients, on Turso, Turso with `?mvcc` and Postgres.

### 12-hour load run, the server of this release
**Passed with one explained false alarm of the test kit, on `45e45387`** (debug build, 12 hours, December 31, 2026 to January 1, 2027), on all three databases. Each server was stopped or killed and started again 219 to 230 times in the first eight hours, and then ran for four hours without a stop. After that commit the server and the storage library changed only in their version number. The waker, which this run did not use, got a fix for macOS ([#184](https://github.com/oakprow-labs/harbormaster/pull/184)).

- **Found:** 1.0 to 1.4 million requests on each, 0.4 to 0.6 million of them on what this release adds. At the end each database, read without harbormaster, had the notes and tasks that the clients' record says it should. Both Turso files passed SQLite's integrity check. 304 to 339 backups on each were checked, and 39 to 44 restores made.
- **The false alarm,** and the reason why the run's own report says FAIL: on Turso with `?mvcc`, one search was refused while the server was being restarted on purpose. It was sent before the new server listened, but the kit looked at whether the server was up only when it read the answer, 90 ms later. Two checks, each on its own, came to this from the logs and the code. The kit is repaired for later runs.
- **Slowest small request** (reading, claiming, claiming again or renewing a task, or adding a note; not over MCP): 2.5 s on Postgres, 3.6 s on Turso and 5.8 s on Turso with `?mvcc`, all in the sixth hour. 99% of these requests took at most 0.46 s in the worst hour. Some other writes took longer: for assigning a task on Turso that figure is 0.62 s.
- **Upgrades:** 1,140 checks, none failed, for 18 databases filled by the three released versions. In all 18 the new server was also killed while it started, 10 to 13 times.

### Upgrades, earlier commit
**Passed, on `85adbe73`** (December 27, 2026): 1,140 checks, none failed. `0.1.0-alpha.1`, `0.2.0-alpha.1` and `0.2.0-alpha.2` each filled a database of each of the three kinds, and was stopped once cleanly and once by kill -9: 18 upgrades. In all 18 the new server was also killed by kill -9 while it started, 8 to 12 times, before it listened. Afterwards every row was as the old server had shown it, and a backup restored into another kind of database was equal. `0.2.0-alpha.2` refused each upgraded database. Going back to `0.2.0-alpha.2` with its backup was not a part of this run.

### 12 hours with restarts, earlier commits
**Passed, on `85adbe73`** (December 27 to 28, 2026), on all three databases: no violation over 1.1 to 1.5 million requests on each, while each server was stopped or killed and started again more than 200 times. The same run on Postgres alone passed again with the fix of [#154](https://github.com/oakprow-labs/harbormaster/pull/154).

### Three days without a restart
**Passed, on an earlier commit, `85adbe73`** (debug build, 72 hours, December 27 to 30, 2026). One server for each of the three databases was never restarted.

- **Found:** no violation, over about 960,000 to 975,000 requests on each. At the end each database, read without harbormaster, had the notes and tasks that the clients' record says it should. Both Turso files passed SQLite's integrity check. 274 to 276 backups on each were checked, and 47 restores made on each.
- **Memory** ended at 65 to 113 MiB. Open files and threads stayed level.
- **Messages from the servers:** only the checkpoint one, 5 times on Turso and 14 times with `?mvcc`.
- **Slowest small request:** 3.7 s (a read of one task, on Turso). In the worst hour, 99% of backups took up to about 17.5 s on Turso, 10.8 s on Postgres and 4.2 s with `?mvcc`.
- **Not judged on Postgres:** how long small requests waited beside long reads. Too few of them ran at the same time to say.

**What changed since that commit**, so that this run did not cover it:

- Long lists and backups on Postgres give way to other requests ([#154](https://github.com/oakprow-labs/harbormaster/pull/154)). The second 12-hour run on Postgres above had this.
- Long list and search replies are written in pieces, and Nagle's algorithm is off ([#158](https://github.com/oakprow-labs/harbormaster/pull/158)).
- The skill text ([#153](https://github.com/oakprow-labs/harbormaster/pull/153)).
- The command line, `restore` through links ([#159](https://github.com/oakprow-labs/harbormaster/pull/159)), broken input, lost connections, `harbormaster-mcp` and the dashboard ([#160](https://github.com/oakprow-labs/harbormaster/pull/160)), keyword search on Turso, opening a database and the write queue ([#161](https://github.com/oakprow-labs/harbormaster/pull/161)).
- The waker and the log programs, which are new and separate from the server.
- The tables and the schema number did not change.

### A much bigger board
110,000 tasks and 700,000 notes, compared with 1,000 and 6,000, on December 28, 2026, with debug builds. It took about two hours for the three databases. It passed on Turso and `?mvcc`. Postgres failed, because small requests waited too long beside long reads (no data was wrong), and passed with the fix of [#154](https://github.com/oakprow-labs/harbormaster/pull/154). The changes after that one, listed above, were not run on the big board.

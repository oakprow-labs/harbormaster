# Running a per-org harbormaster on a private mesh

For one organisation: one server and one Postgres database on a machine every member machine can reach over a private network (a WireGuard mesh such as NetBird or Headscale). The machines run agent sessions, in Claude Code or another MCP client, that reach the server through `harbormaster-mcp`. The mesh and the allowlist are the outer gate ([ADR 0042](adr/0042-mesh-bind-and-allowlist.md)), and each machine has a [token](USAGE.md#tokens). Put on the mesh only machines you trust. **No release has tokens yet**: with a released version, leave out every step about them, and the mesh and the allowlist are the only gate.

## What has been run
On 2026-12-22 the database, server, health check, backup and restore steps below were run once on one Linux machine, with their paths and ports changed: Postgres 16.2 in a temporary directory, loopback addresses in place of mesh addresses, no `sudo`, and an ordinary account mapped to the `harbormaster` role. The install line was run against a local clone. The request that frees a stuck claim (section 4) was run against a server on loopback with a Turso file. Of the password variant, `createuser --pwprompt` (password fed on standard input) and the server's login over TCP with `PGPASSWORD` were run. CI tests Postgres 18.7 and 19.0.

On 2026-12-23 the steps "Back up", "Check a backup" and "Restore" of section 5 were run on one Linux machine, with the same changes: a board went from a Turso file to Postgres 16.2 and back, and both copies were compared with the first through `sqlite3` and `psql`, not harbormaster. Cron, a second machine and the other steps of "Move a board to another machine" were not part of it.

On 2026-12-24 the commands of sections 5 and 6 and of "Back up" in [USAGE.md](USAGE.md) were run once on one Linux machine, on Turso and on Postgres 16.2, with a debug build of `0211dd9`: with other paths and ports, small scripts in place of `sudo` and `systemctl`, and without cron, `journalctl` and `scp`. The upgrades started from databases written by the released `0.2.0-alpha.1` (on Turso also with `?mvcc`) and `0.1.0-alpha.1`. Every row was there afterwards, going back to `0.2.0-alpha.1` from the backup worked, and no command had to be corrected.

On 2027-01-01 the token commands of sections 2 to 5 were run on one Linux machine, on Turso files, with a debug build of the code that brought tokens, its own paths, loopback and private addresses, and without `sudo`, cron or systemd. Releasing a claim of no machine was run as section 4 says, with a Turso file. **Not run with tokens:** the upgrade from an older version (section 6), Postgres from this page, a second machine, a mesh.

**Not run:** the systemd unit (only checked with `systemd-analyze verify`), anything with `sudo` or a system user, the host firewall, the mesh, and a second machine. The SSH tunnel has its own list in [TUNNEL.md](TUNNEL.md).

## What you need
- A Linux host for the server (the "hub"). It can be a small cloud machine.
- Postgres on the hub, reached over its local socket.
- Rust 1.95 or newer, to build `harbormaster` and `harbormaster-mcp`.
- The mesh up, with the hub's mesh address known (for example `100.64.0.10`).

Install from a commit of this repository that you have chosen, on the hub and on every machine:

```sh
cargo install --locked --git https://github.com/oakprow-labs/harbormaster --rev COMMIT harbormaster harbormaster-mcp
```

`--locked` builds the dependency versions that were tested. The released crates work too (`cargo install --locked harbormaster@0.2.0-alpha.2 harbormaster-mcp@0.2.0-alpha.2`). Older ones are too old for this page: `0.2.0-alpha.1` has no `harbormaster backup`, and `0.1.0-alpha.1` listens on loopback only.

On the hub, put the server where the unit below expects it:

```sh
sudo install -m 755 ~/.cargo/bin/harbormaster /usr/local/bin/harbormaster
```

## 1. Postgres
Create a system user for the server, and a role and database of the same name. Postgres then knows the user by its local account (`peer` authentication, the default for the local socket on Debian and Ubuntu), so there is no password to store or leak:

```sh
sudo useradd --system --shell /usr/sbin/nologin harbormaster
sudo -u postgres createuser harbormaster
sudo -u postgres createdb --owner harbormaster harbormaster
```

The database URL is then `postgres://harbormaster@localhost/harbormaster?host=/var/run/postgresql`. Keep Postgres off every non-local interface (`listen_addresses = 'localhost'`). The server creates its tables on start and adds new columns itself on upgrade.

If you must use a password, never put it in the URL: the URL is on the server's command line, where any local user can read it with `ps`. Set it with `sudo -u postgres createuser --pwprompt harbormaster` in place of the `createuser` line above, use `postgres://harbormaster@127.0.0.1:5432/harbormaster` as the URL, and add `PGPASSWORD=...` to the root-only environment file below. The `sudo -u harbormaster pg_dump` and `pg_restore` lines in section 5 use the local socket, so keep `peer` authentication for it (the default).

## 2. The server
The server on a mesh address needs the list of [tokens](USAGE.md#tokens), so make the hub's own first. One is for the hourly backup, in a file that only the server's user can read:

```sh
sudo install -d -o harbormaster -g harbormaster -m 700 /etc/harbormaster
sudo -u harbormaster harbormaster new-token backup /etc/harbormaster/backup.token
```

For the sessions on the hub, as the user who runs them:

```sh
mkdir -p -m 700 ~/.config/harbormaster
harbormaster new-token hub ~/.config/harbormaster/token
```

Each command prints a line `NAME=HASH` for `HARBORMASTER_TOKENS`. The other machines add theirs in section 3.

Run the server as its user, bound to the hub's mesh address. List the addresses that may connect, the hub's own included: without it, sessions and checks on the hub are closed with no reply.

```sh
# /etc/harbormaster.env (chmod 600, owned by root)
HARBORMASTER_URL=postgres://harbormaster@localhost/harbormaster?host=/var/run/postgresql
HARBORMASTER_ADDR=100.64.0.10:7878
HARBORMASTER_ALLOW=100.64.0.10/32,100.64.0.21/32,100.64.0.22/32
HARBORMASTER_TOKENS=backup=HASH,hub=HASH
```

The address must be a private one (127/8, 10/8, 172.16/12, 192.168/16, 100.64/10, or their IPv6 equivalents). Wildcard and public addresses are refused. On a WireGuard mesh a peer's source address is tied to its key, so a list of single addresses names machines.

The unit, `/etc/systemd/system/harbormaster.service`:

```ini
[Unit]
Description=harbormaster
After=network-online.target postgresql.service
Wants=network-online.target
StartLimitIntervalSec=0

[Service]
User=harbormaster
EnvironmentFile=/etc/harbormaster.env
ExecStart=/usr/local/bin/harbormaster ${HARBORMASTER_URL} ${HARBORMASTER_ADDR}
Restart=on-failure
RestartSec=2

[Install]
WantedBy=multi-user.target
```

The server exits if the mesh address does not exist yet. `Restart=on-failure` with `StartLimitIntervalSec=0` makes systemd keep trying until it does.

Run one server per database. A second one stops after 10 seconds with "another harbormaster server is using this database" (ADR 0058). The server also exits when a write finds Postgres unreachable for 10 to 15 seconds, and systemd starts it again. The exit can take up to 5 seconds longer, while the last replies are sent (ADR 0032). Connect to Postgres directly, not through a pooler in transaction mode: the lock does not work through one. Run one server per database with `0.2.0-alpha.1` and `0.1.0-alpha.1` too: they do not take this lock, so nothing stops a second one, and the exit and pooler notes above do not apply to them.

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now harbormaster
journalctl -u harbormaster
```

Also block the port with the host firewall for anything but the mesh interface and the loopback interface. Sessions and checks on the hub, even ones that use the mesh address, go over loopback, and so does the SSH tunnel. The allowlist already drops other peers, but a closed port is a second gate.

To see the tasks in a browser, run the dashboard beside the server: [DASHBOARD.md](DASHBOARD.md).

## 3. Each machine
Make the machine's token on the machine itself, as the user who runs the sessions:

```sh
mkdir -p -m 700 ~/.config/harbormaster
harbormaster new-token pc ~/.config/harbormaster/token
```

Add the line it prints to `HARBORMASTER_TOKENS` on the hub, after a comma, and restart the server (`sudo systemctl restart harbormaster`).

Add `harbormaster-mcp` to the MCP client, pointing at the hub's mesh address. The address must be an IP and port, not a host name. For Claude Code, that is the project's `.mcp.json` (or the user's config); for other programs, see [CLIENTS.md](CLIENTS.md), which also says which were tried:

```json
{"mcpServers": {"harbormaster": {"command": "harbormaster-mcp", "args": ["100.64.0.10:7878"], "env": {"HARBORMASTER_TOKEN_FILE": "/home/me/.config/harbormaster/token"}}}}
```

`harbormaster-mcp` starts and lists its tools even when the server is not up; calls fail until the server answers.

Copy the skill (`skills/harbormaster/SKILL.md`) to `.claude/skills/harbormaster/` for Claude Code, or to `.agents/skills/harbormaster/` for other programs, so sessions know to claim a task before touching it, renew its lease, and finish with `task_done`, `task_fail` or `task_release`.

Sessions call themselves `machine/session`, for example `pc/alice` ([ADR 0080](adr/0080-briefs-names-and-filters-in-the-mcp-tools.md)). If the host name will not do as the machine's name, write the name to use in the project's `AGENTS.md` (`CLAUDE.md` for Claude Code), the same for every session on that machine. With tokens, `machine` must be the name in that machine's line of the list.

### Before the mesh is up: an SSH tunnel
The server stays on loopback and each machine forwards one port to it over SSH, with a key that can do nothing else. [TUNNEL.md](TUNNEL.md) has the steps for a Windows PC, a trial to run first on a throwaway board, and what to do when something fails.

A session may start before the server or the tunnel is up: the tools are listed, and calls fail until the server answers.

## 4. Check it works
From any machine, with the MCP server configured, ask a session to create a task, claim it and list tasks. From a shell on a machine that has the `harbormaster` program and a token:

```sh
HARBORMASTER_TOKEN_FILE="$HOME/.config/harbormaster/token" harbormaster list-repos 100.64.0.10:7878
```

Exit 0 means that the server took the token and can read its database (it does not test a write). A board with no repo to list says so. A peer outside the allowlist is closed at once. On a server without a list of tokens, which includes every released version (they have no `list-repos`), this works too and a reply of `{"count":N}` means the same:

```sh
printf '{"op":"count_notes"}\n' | timeout 2 nc 100.64.0.10 7878
```

### Free a stuck claim
A claim stored without a lease, by `0.1.0-alpha.1` or older, never expires. If its holder is gone, free it by hand. Ask a session for the claimed tasks (`task_list` with `state` `claimed`) and read the holder's name and the claim's current version. A claim with `"lease_until":null` has no lease. Make sure its holder has really stopped.

If the holder's name begins with a machine's name, a session on that machine can end it: `task_release` with that `owner` and `version`. Otherwise, as for most claims from before tokens, no token may write that name. Then, on the hub, stop the server and start it by hand on a loopback port without the list. While it runs, every local user can use that port without a token:

```sh
sudo systemctl stop harbormaster
sudo -u harbormaster harbormaster 'DATABASE-URL' 127.0.0.1:7999
```

In a second terminal:

```sh
printf '{"op":"list_tasks","state":"claimed"}\n' | timeout 2 nc 127.0.0.1 7999
printf '{"op":"release_task","id":"TASK","owner":"OWNER","version":VERSION}\n' | timeout 2 nc 127.0.0.1 7999
```

Then stop that server with Ctrl-C and run `sudo systemctl start harbormaster`. The server keeps each connection open, so `timeout` ends `nc`; look at the reply, not the exit status.

`{"released":true}` means the task is open again and the old holder's version no longer works. `{"released":false}` means the name or version does not match: read again. A claim whose lease has ended cannot be released. Claim the task again (`task_claim` takes it over), under a name that the task is for. If nobody with such a name is left, assign it to another name or to anyone first (`assign_task`, see [A task for someone](USAGE.md#a-task-for-someone)).

## 5. Backups
harbormaster keeps no state outside its database. Keep backups on a second disk or another machine: a backup on the same disk as the database is lost with it. Whoever can read a backup can read every note and brief.

`harbormaster backup` and `harbormaster restore` work the same on Turso and Postgres ([ADR 0063](adr/0063-backup-file.md)). They came with `0.2.0-alpha.2`: with an older version, or if you prefer the database's own tools, use "Postgres dumps" and "Turso files" below.

### Back up
The server keeps running. The address is the one it listens on:

```sh
sudo install -d -o harbormaster -g harbormaster -m 700 /var/backups/harbormaster
sudo -u harbormaster env HARBORMASTER_TOKEN_FILE=/etc/harbormaster/backup.token harbormaster backup 100.64.0.10:7878 /var/backups/harbormaster/$(date +%F-%H%M).backup
```

It says how many tasks and notes it wrote, and how many repo limits if there are any, and exits 0 only for a whole file that it has read back and checked. Take one every hour from cron or a systemd timer: a restore brings back only what was there when the backup was taken. For cron, put this line in the crontab of the server's user (`sudo crontab -u harbormaster -e`); there `%` is written `\%`:

```
0 * * * * HARBORMASTER_TOKEN_FILE=/etc/harbormaster/backup.token /usr/local/bin/harbormaster backup 100.64.0.10:7878 /var/backups/harbormaster/$(date +\%F-\%H\%M).backup
```

On a server with tokens, a backup without the variable fails. Remove old backups yourself.

The command never overwrites a file. If it was killed, `NAME.partial` stays behind; remove it.

### Check a backup
Restore it into memory. This reads and checks the whole file, writes every row to a database and compares them, and leaves nothing behind:

```sh
sudo -u harbormaster harbormaster restore /var/backups/harbormaster/NAME.backup turso://:memory:
```

For a server that uses Postgres, also try it once in a scratch database, as "Restore" below says.

### Restore
1. Stop every session and every `harbormaster-mcp`, then the server (`sudo systemctl stop harbormaster`).
2. If the old database can still be read, start the server on a loopback port only you know, take a last backup and stop it again. Work done after the backup you restore is lost.
3. Move the old database away and restore into a new one. Keep the old one until the new one is checked:

   ```sh
   # Postgres
   sudo -u postgres psql -c "ALTER DATABASE harbormaster RENAME TO \"harbormaster_old_$(date +%F_%H%M%S)\""
   sudo -u postgres createdb --owner harbormaster harbormaster
   sudo -u harbormaster harbormaster restore /var/backups/harbormaster/NAME.backup 'postgres://harbormaster@localhost/harbormaster?host=/var/run/postgresql'

   # Turso
   old=/var/lib/harbormaster/old-$(date +%F-%H%M%S)
   sudo -u harbormaster mkdir -m 700 "$old" &&
     sudo -u harbormaster sh -c 'mv /var/lib/harbormaster/crew.db* "$1"/' sh "$old"
   sudo -u harbormaster harbormaster restore /var/backups/harbormaster/NAME.backup turso:///var/lib/harbormaster/crew.db
   ```

   Add `?mvcc` to the Turso URL if the server uses it. If you restore a second time, for example because it was the wrong backup, run all of these lines again. The time in the name gives each old database a place of its own; never move one into a directory that has another in it.
4. Start the server, check it (section 4), then start the sessions.

What it refuses, and what to do:

| Message | What to do |
|---|---|
| "the backup is cut off", "the backup is damaged", "line endings were changed to CRLF" | the database was not touched; copy the file again or use another one |
| "the backup has schema ...; use a newer one" | install the version that made it, or a newer one |
| "the database is not empty" | nothing was changed; restore into an empty one |
| "another harbormaster server is using this database" (Postgres), "Locking error" (Turso) | stop the server |
| "... is left from another database" | move that `-wal` or `.db-log` file away with its database |
| "... is an empty file and not a database" | remove that file |
| "another restore into ... is running" | wait for it |
| "... is whole, but its directory could not be synced" | the board or the backup is there and complete; check the disk, and run `sync` |

**A warning about two clocks.** "one of two clocks is wrong" means that the backup carries a later time than this machine has. The restore goes on, and the next line says how it ended. Set the wrong clock right. If you restore the same file again, make sure that no session from after the first restore is still running: its claims may not be refused.

A restore that failed or was killed leaves the database empty or, if it was at its very end, whole. Run it again in both cases: "not empty" with the numbers of the backup means that it was whole. For a new Turso file, a restore that was killed also leaves a directory `crew.db.restoring`. It may hold a copy of the board; the next restore into `crew.db` clears it.

**Claims after a restore.** A task that is not `done` has a new, much higher version, so nobody can go on with a claim from before the restore. A task that was claimed still shows its owner. When its lease has ended, a name that the task is for can take it over, and `assign_task` opens it for another name. It can also be freed at once, as "Free a stuck claim" (section 4) says.

### Move a board to another machine
The same steps move a board from Turso to Postgres or back.

1. Let the sessions finish or release their tasks, then stop them and every `harbormaster-mcp`.
2. On the old machine, stop the server and start it by hand on another loopback port, so that no forgotten session can write to it. Leave it running in that terminal:

   ```sh
   sudo systemctl stop harbormaster
   sudo -u harbormaster harbormaster 'DATABASE-URL' 127.0.0.1:7999
   ```
3. In a second terminal, take the backup from that port (`harbormaster backup 127.0.0.1:7999 move.backup`). Then stop the server with Ctrl-C, and make sure it does not start again (`sudo systemctl disable harbormaster`).
4. Copy the file to the new machine over an encrypted link (`scp`). There, give it to the server's user, delete the copy, and check it as above:

   ```sh
   sudo install -d -o harbormaster -g harbormaster -m 700 /var/backups/harbormaster
   sudo install -o harbormaster -g harbormaster -m 600 move.backup /var/backups/harbormaster/
   ```
5. On the new machine, make the database (section 1), restore into it, and start the server (section 2). The other machines' lines of `HARBORMASTER_TOKENS` can be copied from the old one.
6. Point every MCP client (for Claude Code, every `.mcp.json`) at the new address, and start the sessions.
7. Keep the old database until the new board has been used for a while, but never start a server on it again. Then delete it and `move.backup`.

### Postgres dumps
Dumps can be taken while the server runs:

```sh
sudo install -d -o harbormaster -g harbormaster -m 700 /var/backups/harbormaster
sudo -u harbormaster pg_dump --format=custom --file=/var/backups/harbormaster/$(date +%F).dump harbormaster
```

Run the second line nightly from cron or a systemd timer. In a crontab, write `%` as `\%`.

Test a restore into a scratch database before relying on it:

```sh
sudo -u postgres createdb --owner harbormaster harbormaster_restore
sudo -u harbormaster pg_restore --exit-on-error --dbname=harbormaster_restore /var/backups/harbormaster/DATE.dump
```

Start a second server on it, on another loopback port, and check the reply to `count_notes`:

```sh
sudo -u harbormaster harbormaster 'postgres://harbormaster@localhost/harbormaster_restore?host=/var/run/postgresql' 127.0.0.1:7879
```

Then stop it with Ctrl-C and drop the scratch database (`sudo -u postgres dropdb harbormaster_restore`). To restore a dump for real:

```sh
sudo systemctl stop harbormaster
sudo -u postgres dropdb harbormaster
sudo -u postgres createdb --owner harbormaster harbormaster
sudo -u harbormaster pg_restore --exit-on-error --dbname=harbormaster /var/backups/harbormaster/DATE.dump
sudo systemctl start harbormaster
```

A restored dump brings the old versions of the tasks back, so stop every session before it: one that goes on with an old claim is not always refused.

### Turso files
A server can use a Turso file in place of Postgres (`turso:///var/lib/harbormaster/crew.db`, `?mvcc` for MVCC). The server does not create the directory, so make it first:

```sh
sudo install -d -o harbormaster -g harbormaster -m 700 /var/lib/harbormaster
```

A new `?mvcc` database is made as `crew.db.unfinished.db` and gets its name when it is complete (ADR 0084). If a stop or a crash cuts that off, start the server again: it clears up and makes the database. Three errors need you:

- `a program was cut off while it made this database`: an older version, or a start on an empty `crew.db`, left a file that cannot be used. It holds no notes or tasks. Delete the files that the message names and start again.
- `crew.db does not exist, but ... is there and holds data`: the database file is gone and its log is not. Put the database back beside it (see the restore below). Move the log away only if you are sure that you do not need it.
- `cannot make ...: ...crew.db.unfinished...: Permission denied`: there is no database yet, and an earlier try, for example with `sudo`, left a file that this server may not change. Make sure that no other server is starting on this path, delete the `crew.db.unfinished.*` files and start again. Beside an existing database such files do no harm.

Do not copy the files while it runs. Stop it with `systemctl stop harbormaster` and check how it exited (`systemctl show -p ExecMainStatus harbormaster`):

- Exit 0: the final checkpoint ran. Copy the database file.
- Anything else, or a kill: copy the database, its `-wal` file (`crew.db-wal`) and its `.db-log` file (`crew.db-log`: the extension replaced) together, those that exist. Recent writes may be only in them.

Copying all three after a clean stop does no harm. To restore, stop the server, move the old files away, put the copies in place under their old names, make them owned by `harbormaster` again (`sudo chown harbormaster:harbormaster /var/lib/harbormaster/crew.db*`) and start it. The server cannot open a file it may not write.

## 6. Upgrades
### To a version with tokens
On a mesh the new server does not start without a list, and the unit would try again for ever. So:

1. Finish or release the claims, and assign the tasks, that are under names which do not begin with their machine's name ([USAGE.md](USAGE.md#turn-tokens-on)).
2. Stop the sessions, every `harbormaster-mcp`, the wakers, the dashboard and the backup's cron line. Take a backup, without the variable, and stop the server.
3. Install the new programs everywhere.
4. Make the tokens (sections 2 and 3), put `HARBORMASTER_TOKENS` in `/etc/harbormaster.env` and start the server.
5. Set `HARBORMASTER_TOKEN_FILE` for every client (section 3, section 5, [DASHBOARD.md](DASHBOARD.md#with-tokens), [WAKER.md](WAKER.md#with-tokens)), start them, and check (section 4).

[Replacing and removing a token](USAGE.md#replace-or-remove-a-token) works the same here: edit the file and restart the server.

### Any upgrade
Stop the sessions and every `harbormaster-mcp`, take a backup while the server still runs (section 5), stop the server, install the new binaries everywhere, start the server, then the sessions. The [release notes](release-0.2.0-alpha.2.md) list what breaks. A server up to `0.2.0-alpha.1` cannot give a backup file: use "Postgres dumps", or stop it and copy the "Turso files". The server updates the schema on start.

A session that says "t1 has a brief that this client cannot show; upgrade harbormaster-mcp" still runs a `harbormaster-mcp` from before briefs. Install the new one and restart that session ([ADR 0078](adr/0078-a-brief-goes-only-to-a-client-that-shows-it.md)).

Copy the new skill to every project as well (section 3). With the old one, sessions use names without a machine, which `task_claim` and `task_create` refuse. Do not copy it before the new `harbormaster-mcp` is there: an old one ignores `about` and puts the note on no task.

The database keeps the number of its schema (ADR 0059). A server that is older than the database changes nothing and exits 1 with "this database has schema 2; this harbormaster knows up to 1; use a newer one" (with the real numbers): install the newer version, or restore the backup. A server that was already running does the same at its next write after it has lost the lock, for example when Postgres restarts. A server that lost its lock keeps answering reads from a newer database until its next write. The unit restarts a server that exits every 2 seconds without limit, so stop it with `sudo systemctl stop harbormaster` and look for the message with `journalctl -u harbormaster`.

No version up to `0.2.0-alpha.1` checks the number or takes the lock of ADR 0058, so `0.1.0-alpha.1` and `0.2.0-alpha.1` open an upgraded database without an error or a warning, and read and write it. Stop all of them before the upgrade and never start one on an upgraded database. To go back to one, first restore the backup made before the upgrade.

The reliability suite (`crates/harbormaster/tests/reliability.rs`) kills the server during writes, on Turso and on Postgres, and checks that no acknowledged note is lost. A crash of Postgres itself and a power loss are not tested.

### Upgrading from `0.1.0-alpha.1`
Two release notes list what breaks: those of [`0.2.0-alpha.1`](release-0.2.0-alpha.1.md) and those of [`0.2.0-alpha.2`](release-0.2.0-alpha.2.md). Upgrade the server, the clients and every `harbormaster-mcp` together, restart `harbormaster-mcp` after the server, and never open the database with `0.1.0-alpha.1` again: it can claim finished tasks. Stop every `0.1.0-alpha.1` server on the database first. Like `0.2.0-alpha.1`, it does not take the lock of ADR 0058, so nothing stops it from running beside the new server, and one left running can still make a claim that never ends. The upgrade changes no row, so a claim the old version stored without a lease still has no end, and nobody can take that task over. `0.1.0-alpha.1` could not finish a task, so the work may be long done. After the upgrade, list what is claimed with the command under "Free a stuck claim" in section 4.

For each task with `"lease_until":null` (or one years away), check with its owner, then end the claim with the `owner` and `version` the list shows: `finish_task` if the work was done, `release_task` if it was not.

With a list of tokens no token may write such a name: send these as "Free a stuck claim" says, to a server started by hand without the list.

```
{"op":"finish_task","id":"t1","owner":"oakprow","version":1,"outcome":"done"}
{"op":"release_task","id":"t2","owner":"oakprow","version":1}
```

## 7. Known limits
- A token names a machine, not a session, and any token can read and change almost everything ([what it does not protect](USAGE.md#what-a-token-does-not-protect)). Released versions have no authentication.
- One server and one database per org. Several orgs on one database with row-level security is a later phase.
- `harbormaster-mcp` gives up after 5 seconds connecting and 30 seconds on a call (ADR 0055); the client library has no time limit of its own.
- Agents cannot wait for a task or be told one is ready; a coordinator polls `task_list`.
- On a Postgres database whose default isolation level is `REPEATABLE READ` or `SERIALIZABLE`, a write that is one statement, such as a renewal, finish, release, assignment or cancellation, can fail with "could not serialize access" where it should answer `false`, if another connection changes the same task at that moment. Claims, takeovers and reopens set their own level. The failed call writes nothing, and asking again is safe. To avoid it, run `sudo -u postgres psql -c "ALTER DATABASE harbormaster SET default_transaction_isolation = 'read committed'"` and restart every program that uses the database. A level set on the role or in the URL's options overrides the database's, so change it there too.

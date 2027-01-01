# Watching the board in a browser

`harbormaster-dashboard` runs beside the server and serves a web page of its tasks. The page only shows the board: nothing on it changes a task. It is optional, and sessions do not need it. Why it works this way is in ADRs [0070](adr/0070-dashboard-listener.md), [0072](adr/0072-dashboard-shared-copy.md), [0079](adr/0079-dashboard-page.md) and [0082](adr/0082-dashboard-beside-the-server.md).

## What has been run
On 2026-12-23, on one Linux machine, against throwaway boards and with other ports than the ones below:

- the dashboard installed with the line of section 1 (from a local clone), started before and after the server, stopped with Ctrl-C and with SIGTERM, and left running while the server was stopped, started again and made to hang; with a Turso file and with Postgres 16.2;
- a board with a task for each badge of section 4 and for each section but the first, and what is advised there for a claim that ended and one without an end;
- the `ssh` command and both key lines of section 3, through an `sshd` started by an ordinary account on a loopback port. For `tunnel.ps1`, its `ssh` command was run from a shell, without the loop;
- every message of section 5 except the one about 16 MiB.

**Not run:** the systemd unit (only checked with `systemd-analyze verify`), anything with `sudo`, PowerShell or Windows, a second machine, a mesh address, and a browser: the pages were fetched with `curl`.

## 1. Install
The dashboard is not on crates.io. Build it on the server's machine, from the same commit as the server. For the released server, write `--tag v0.2.0-alpha.2` in place of `--rev COMMIT`:

```sh
cargo install --locked --git https://github.com/oakprow-labs/harbormaster --rev COMMIT harbormaster-dashboard
```

## 2. Start and stop
```sh
harbormaster-dashboard 127.0.0.1:7878 127.0.0.1:7880
```

- **The first address is the server's**, as the sessions on that machine use it. For a server on a mesh address it is that address (`100.64.0.10:7878` in [RUNBOOK.md](RUNBOOK.md)), and `HARBORMASTER_ALLOW` must list the machine's own address, as it does there.
- **The second is where the page listens.** It must be a loopback address. The port is your choice; 7880 is the one used on this page.
- Both are an IP address and a port, never a name.

It prints `harbormaster-dashboard listening on http://127.0.0.1:7880/`. Open that address in a browser on the same machine, or go to section 3. Stop it with Ctrl-C.

To check it from a shell:

```sh
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:7880/
```

`200` means that it has read the board, `503` that it runs but cannot, and `000` that nothing answers there.

The order does not matter: the dashboard may start before the server, and it finds the server again by itself after a restart. It stores nothing, so there is nothing to back up. Stopping it changes no task and no claim. When you upgrade the server, upgrade it too.

### As a service
Put the program where the unit expects it:

```sh
sudo install -m 755 ~/.cargo/bin/harbormaster-dashboard /usr/local/bin/harbormaster-dashboard
```

The unit, `/etc/systemd/system/harbormaster-dashboard.service`:

```ini
[Unit]
Description=harbormaster dashboard

[Service]
DynamicUser=yes
ExecStart=/usr/local/bin/harbormaster-dashboard 127.0.0.1:7878 127.0.0.1:7880
Restart=on-failure
RestartSec=2

[Install]
WantedBy=multi-user.target
```

In `ExecStart`, use the server's own address, as explained above. [`DynamicUser=yes`](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html#DynamicUser=) runs it as a user of its own that exists only while it runs. Do not run it as `harbormaster`: that user can open the database.

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now harbormaster-dashboard
sudo systemctl stop harbormaster-dashboard
journalctl -u harbormaster-dashboard
```

### With tokens
On a server with a list of [tokens](USAGE.md#tokens) (in no release yet), the dashboard needs one. By hand:

```sh
mkdir -p -m 700 ~/.config/harbormaster
harbormaster new-token dashboard ~/.config/harbormaster/dashboard.token
HARBORMASTER_TOKEN_FILE="$HOME/.config/harbormaster/dashboard.token" harbormaster-dashboard 127.0.0.1:7878 127.0.0.1:7880
```

Put the printed line in the server's list and restart the server. For the service, use a fixed user that owns the file, in place of `DynamicUser=yes`:

```sh
sudo useradd --system --shell /usr/sbin/nologin harbormaster-dashboard
sudo install -d -o harbormaster-dashboard -g harbormaster-dashboard -m 700 /etc/harbormaster-dashboard
sudo -u harbormaster-dashboard harbormaster new-token dashboard /etc/harbormaster-dashboard/token
```

and in the unit, under `[Service]`:

```ini
User=harbormaster-dashboard
Environment=HARBORMASTER_TOKEN_FILE=/etc/harbormaster-dashboard/token
```

**Not run:** the `sudo` lines and this service. systemd's `LoadCredential` could hand the file to a `DynamicUser`, but nobody has tried it, and such a file may be refused for its rights.

The token is the dashboard's, not the viewer's: the page shows the board to anyone who can open it.

## 3. From another machine
The page listens on loopback only, so another machine reaches it through SSH. No port is opened for it.

**Who can read it:** every user and program on the server's machine and, while a tunnel is up, on the machine at its other end. They see the titles, ids and holders of the tasks.

### With your own login on the server
```sh
ssh -N -L 127.0.0.1:7880:127.0.0.1:7880 you@SERVER
```

It prints nothing while it works. Open `http://127.0.0.1:7880/` on your machine. If 7880 is taken there, change the first 7880 in the command and open that port.

### With the tunnel of a PC
In [TUNNEL.md](TUNNEL.md) the PC's key may reach one port. Give its line in `authorized_keys` a second `permitopen`:

```
restrict,port-forwarding,permitopen="127.0.0.1:7878",permitopen="127.0.0.1:7880",permitlisten="localhost:1",command="/bin/false" ssh-ed25519 AAAA... pc-name
```

It counts for new connections only. On the PC, run `tunnel.ps1` once more, in a second window:

```powershell
powershell -ExecutionPolicy Bypass -File "$env:USERPROFILE\harbormaster\tunnel.ps1" -Server SERVER -Port 7880
```

Stop it with Ctrl+C in that window. Keep the two tunnels apart: one `ssh` for both ports ends when either port is taken on the PC, and then the sessions lose the board as well. The search for the tunnel's `ssh` in TUNNEL.md now finds two; each has its port in its command line.

### For someone who only looks
Give that person a key of their own, with the page's port and not the server's:

```
restrict,port-forwarding,permitopen="127.0.0.1:7880",permitlisten="localhost:1",command="/bin/false" ssh-ed25519 AAAA... viewer-name
```

This key can read the page and cannot change the board. The line goes to the `tunnel` user, and the `Match` block for that user (TUNNEL.md, section 1) is needed here too. On that person's PC, follow section 2 of TUNNEL.md with `-Port 7880`; `harbormaster-mcp`, Python and `.mcp.json` are not needed.

## 4. What the page says
`/` is the board. `/finished` has every failed and done task.

| Section | What is in it |
|---|---|
| Waiting on a person | nothing yet, and it says so (see below) |
| Stuck | the claim ended or has no end, or nobody holds the task and it is passed around |
| Working | claimed, and the claim has not ended |
| Open | nobody holds it |
| Failed | every failed task |
| Done | 50 done tasks by id, not the newest 50 |
| Other | shown only if a task is in a state that the page does not know. Today these are `waiting` and `cancelled`; the row shows the word |

A task is in one section. Its row has the title, the id, the badges, the state, the holder, the end of the claim, how often it was changed (claimed, taken over, released, assigned, cancelled or reopened), and when it last changed, as a time ago such as `5 minutes ago`. A task from before the server kept `updated_at` says `not known` in that column until its next change.

### Badges

| Badge | What it means | What to do |
|---|---|---|
| claim ended ... ago | The holder neither finished nor renewed in time. It may still be working, but it can no longer finish the task with that claim. | Ask a session that the task is [for](USAGE.md#a-task-for-someone) to claim it (`task_claim`); that takes the task over. For long work, claim for longer or renew. |
| claim without an end | A version up to `0.1.0-alpha.1` stored the claim. It never ends by itself. | "Free a stuck claim" in [RUNBOOK.md](RUNBOOK.md), section 4. |
| passed around: changed ... times | 10 times or more. A claim, a takeover, a release, an assignment, a cancel and a reopen count as one each, a renewal, a finish and a failure as none. While somebody holds the task, it stays in Working. | Read its notes (`task_notes`), and search the others for its id or title (`note_search`): it may be too big or unclear, or its sessions may crash. |

No badge does not mean that all is well:

- **A question to a person is not shown.** A task that waits for your answer looks like any other.
- **A holder that has gone quiet is not found.** A crashed session looks healthy until its claim ends: after 15 minutes, or up to 8 hours if it asked for that.
- **A task that has been open for days is not put under Stuck.** The page shows when it last changed (`Last changed`), but does not use that to find old tasks yet.
- **Notes are not shown.** Ask a session to read a task's notes (`task_notes`) or to search them all (`note_search`).
- **After a restore, a task that is passed around is not found** if it was not done in the backup. "Times changed" is "not known" for such a task, also after new claims ([ADR 0063](adr/0063-backup-file.md)).

### How fresh it is
The page loads again every 30 seconds and shows a copy that is at most 5 seconds old, so a change shows after about 35 seconds at the latest. Times are UTC, by the clock of the machine that runs the dashboard.

While the server is away, the page says so above the last copy it has, with the time of that copy. It goes on by itself once the server answers. If the server hangs, the page can take 10 seconds to come.

## 5. When something is wrong

| What you see | Likely cause | Do |
|---|---|---|
| "something is wrong with the token of this program" | no token, or one that the server does not take | read the program's log, and see [With tokens](#with-tokens) |
| "Cannot reach the board" | the server is not running, or the first address is wrong | `systemctl status harbormaster` |
| "Cannot read the whole board: the connection was lost", again and again | `HARBORMASTER_ALLOW` does not list the address the dashboard comes from | add it and restart the server |
| "Cannot read the whole board: the server took too long", or "the server reported an error" | the server or its database is in trouble | `journalctl -u harbormaster` |
| "Cannot read the whole board: too large" | the list of tasks is over 16 MiB ([ADR 0072](adr/0072-dashboard-shared-copy.md)) | no request deletes a task, so this does not pass by itself |
| "Cannot read the whole board: the server did not answer with tasks" | another program is at the first address | correct the address |
| "not a loopback address" at the start | the second address is a private or public one | use `127.0.0.1` and a tunnel |
| "Address already in use" at the start | another program, or a second dashboard, has the port | stop it, or choose another port |
| no page, and `ssh` prints "administratively prohibited" | the key's line lacks `permitopen="127.0.0.1:7880"` | add it and connect again |
| no page, and `ssh` prints "Connection refused" | the tunnel works, but the dashboard is not running | start it on the server |
| "421 Misdirected Request" | the browser used a name that is not the page's | open `http://127.0.0.1:7880/` |

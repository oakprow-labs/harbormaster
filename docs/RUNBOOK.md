# Running a per-org harbormaster on a private mesh

For one organisation: one server and one Postgres database on a machine every member machine can reach over a private network (a WireGuard mesh such as NetBird or Headscale). The machines run Claude Code sessions that reach the server through `harbormaster-mcp`. There is no authentication in 0.1.0 (ADR 0042): the mesh and the allowlist are the only gate, so put on the mesh only machines you trust.

## What you need
- A Linux host for the server (the "hub"). It can be a small cloud machine.
- Postgres on the hub (CI tests 18.7 and 19.0), listening on the local socket or loopback only.
- Rust, to build `harbormaster` and `harbormaster-mcp` (or `cargo install harbormaster harbormaster-mcp` from crates.io).
- The mesh up, with the hub's mesh address known (for example `100.64.0.10`).

## 1. Postgres
Create a role and a database that only harbormaster uses:

```sh
sudo -u postgres createuser --pwprompt harbormaster
sudo -u postgres createdb --owner harbormaster harbormaster
```

Keep Postgres off every non-local interface (`listen_addresses = 'localhost'`). Only the harbormaster process talks to it. The server creates its tables on start and adds new columns itself on upgrade.

## 2. The server
Run it as an unprivileged user, bound to the hub's mesh address, with the mesh range allowed:

```sh
HARBORMASTER_ALLOW=100.64.0.0/10 \
  harbormaster postgres://harbormaster:PASSWORD@localhost/harbormaster 100.64.0.10:7878
```

The address must be a private one (127/8, 10/8, 172.16/12, 192.168/16, 100.64/10, or their IPv6 equivalents). Wildcard and public addresses are refused. Narrow `HARBORMASTER_ALLOW` to the machines' own addresses (`100.64.0.21/32,100.64.0.22/32`) once you know them: on a WireGuard mesh a peer's source address is tied to its key, so that list names machines.

As a systemd unit (`/etc/systemd/system/harbormaster.service`), with the password in a root-only environment file:

```ini
[Unit]
Description=harbormaster
After=network-online.target postgresql.service
Wants=network-online.target

[Service]
User=harbormaster
EnvironmentFile=/etc/harbormaster.env
ExecStart=/usr/local/bin/harbormaster ${HARBORMASTER_URL} ${HARBORMASTER_ADDR}
Restart=on-failure
RestartSec=2

[Install]
WantedBy=multi-user.target
```

```sh
# /etc/harbormaster.env (chmod 600, owned by root)
HARBORMASTER_URL=postgres://harbormaster:PASSWORD@localhost/harbormaster
HARBORMASTER_ADDR=100.64.0.10:7878
HARBORMASTER_ALLOW=100.64.0.0/10
```

Also block the port with the host firewall for anything but the mesh interface. The allowlist already drops other peers, but a closed port is a second gate.

## 3. Each machine
Install `harbormaster-mcp` and add it to the project's `.mcp.json` (or the user's Claude Code config), pointing at the hub's mesh address. The address must be an IP and port, not a host name:

```json
{"mcpServers": {"harbormaster": {"command": "harbormaster-mcp", "args": ["100.64.0.10:7878"]}}}
```

Install the skill (`skills/harbormaster/SKILL.md`) where Claude Code reads skills, so sessions know to claim a task before touching it, renew its lease, and finish with `task_done`, `task_fail` or `task_release`.

Until the mesh is up, test over an SSH tunnel: on the hub keep the server on loopback (`127.0.0.1:7878`), and on the other machine run `ssh -N -L 7878:127.0.0.1:7878 user@hub`, then use `127.0.0.1:7878` in `.mcp.json`. A tunnel that drops fails the call; `harbormaster-mcp` reconnects on the next tool call once the tunnel is back.

## 4. Check it works
From any machine, with the MCP server configured, ask a session to create a task, claim it and list tasks. From the shell, a quick liveness check is a TCP connect plus one request:

```sh
printf '{"op":"count_notes"}\n' | timeout 2 nc 100.64.0.10 7878
```

A reply of `{"count":N}` means the server and database are up. The server keeps the connection open, so `timeout` ends the check; look at the reply, not the exit status. A peer outside the allowlist is closed at once with no reply.

## 5. Backups and upgrades
Back up the Postgres database; harbormaster keeps no other state. A nightly dump to a second disk is enough to start:

```sh
pg_dump --format=custom harbormaster > /var/backups/harbormaster-$(date +%F).dump
```

Test a restore (`pg_restore --dbname=...` into a scratch database) before relying on it. Upgrading harbormaster: stop the service, install the new binary, start it; the server migrates the schema on start. A crash of the server loses no acknowledged note (the reliability suite checks this on Postgres).

### Upgrading from `0.1.0-alpha.1`
Stop every `0.1.0-alpha.1` server on the database first: one left running can still make a claim that never ends. The upgrade changes no row, so a claim the old version stored without a lease still has no end, and nobody can take that task over. `0.1.0-alpha.1` could not finish a task, so the work may be long done. After the upgrade, list what is claimed:

```sh
printf '%s\n' '{"op":"list_tasks","state":"claimed"}' | timeout 2 nc 100.64.0.10 7878
```

For each task with `"lease_until":null` (or one years away), check with its owner, then end the claim with the `owner` and `version` the list shows: `finish_task` if the work was done, `release_task` if it was not.

```
{"op":"finish_task","id":"t1","owner":"oakprow","version":1,"outcome":"done"}
{"op":"release_task","id":"t2","owner":"oakprow","version":1}
```

## 6. Known limits
- No authentication or per-machine identity yet; per-machine tokens are a proposal.
- One server and one database per org. Several orgs on one database with row-level security is a later phase.
- Leases use the server's clock only, so a machine with a wrong clock cannot extend or shorten a lease.
- Agents cannot wait for a task or be told one is ready; a coordinator polls `task_list`.

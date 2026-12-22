# Using harbormaster ourselves (draft)

Status: draft, 2026-12-22. This describes `main`, which has more than the published `0.1.0-alpha.1`.

## Run the server
```
cargo run --release -p harbormaster -- turso:///var/lib/harbormaster/crew.db 127.0.0.1:7878
```
- The first argument is the database URL: `turso://path` or `sqlite://path` (plain WAL), `turso://path?mvcc` (MVCC, chosen when the file is created); its log is `<path with the extension replaced by .db-log>`, so keep one MVCC database per file stem in a directory, or `postgres://user@host/db`.
- The second is the address. By default it must be a loopback address. To serve other machines over a private network (a WireGuard mesh such as NetBird or Headscale), bind the machine's private address and name the peers that may connect with `HARBORMASTER_ALLOW`, a comma-separated list of private CIDR ranges (for example `HARBORMASTER_ALLOW=100.64.0.0/10`). Wildcard and public addresses are always refused, and a range that reaches public space is refused. There is no authentication in 0.1.0: the network is the only gate, so use it only on a mesh whose members you trust (ADR 0042).
- The server creates the tables on start and checkpoints a Turso WAL every 60 seconds (`HARBORMASTER_CHECKPOINT_SECS` changes it); a failed checkpoint is printed to stderr and retried at the next interval.
- Stop it with Ctrl-C or `kill` (SIGINT or SIGTERM): it stops accepting, finishes the writes in progress, checkpoints once and exits 0. Connections still busy after 10 seconds are abandoned.

## Talk to it
One JSON object per line over TCP, one JSON reply per line. A request line may be at most 1 MiB.
```
{"op":"insert_note","id":"<uuid>","ts":1766275200,"author":"oakprow","kind":"decision","body":"use plain WAL"}   -> {"ok":true}
{"op":"get_note","id":"<uuid>"}                  -> {"note":{...}} or {"note":null}
{"op":"count_notes"}                             -> {"count":1}
{"op":"search_notes","keyword":"plain WAL"}      -> {"notes":[...]}   (literal, ignores case; outside ASCII only on Postgres)
{"op":"search_notes_pattern","pattern":"%WAL%"}  -> {"notes":[...]}   (SQL LIKE wildcards)
{"op":"insert_task","id":"t1","title":"fix CI"}  -> {"ok":true}
{"op":"get_task","id":"t1"}                      -> {"task":{"state":"open","owner":null,"version":0,...}}
{"op":"claim_task","id":"t1","owner":"oakprow","expected_version":0}  -> {"claimed":true}   (an open task only; never expires)
{"op":"claim_task_leased","id":"t1","owner":"oakprow","expected_version":0,"ttl":300}  -> {"claimed":true,"lease_until":1766275500}   (expires ttl seconds from now)
{"op":"renew_lease","id":"t1","owner":"oakprow","version":1,"ttl":300}  -> {"extended":true,"lease_until":1766275500}   (owner only, while the lease is live, at the claim's version, which stays the same)
{"op":"reclaim_expired","id":"t1","owner":"other","version":1,"ttl":300}  -> {"reclaimed":true,"lease_until":1766275800}   (only once the lease has expired, at the expired claim's version, which rises by one)
{"op":"insert_note_fenced","id":"n2","ts":5,"author":"oakprow","kind":"observation","body":"...","task":"t1","owner":"oakprow","version":1}  -> {"written":true}   (false and nothing stored once the claim expired, was taken over or released)
{"op":"list_tasks","state":"open"}  -> {"tasks":[...]}   (id order; leave `state` out for all)
{"op":"finish_task","id":"t1","owner":"oakprow","version":1,"outcome":"done"}  -> {"finished":true}   (`done` or `failed`; the owner's live claim at that version only)
{"op":"release_task","id":"t1","owner":"oakprow","version":1}  -> {"released":true}   (the task is open again and its version rises, so the old holder is fenced out)
```
A bad request gets `{"error":"..."}` and the connection stays open: an unknown `op`, a missing field, a wrong type, an empty line or a line over the limit. A line that is not JSON gets the error and then the server closes the connection, so that, for example, an HTTP request cannot run an operation carried in its body (ADR 0053). Inserting a note with an id that exists is a no-op, so a retry is safe. A leased claim expires at the server's clock plus `ttl`; at exactly that second it counts as expired. A granted claim, renewal or reclaim replies with that `lease_until` (Unix seconds, server clock); a refused one has no `lease_until`. `get_task` shows `lease_until` (null for a plain claim). A claim wins only if the task is `open` and `expected_version` is its current version; read the task first, then claim with its version. A held task changes hands only through `reclaim_expired` once its lease has expired, or a new claim after `release_task`. A plain `claim_task` never expires and cannot be taken over: only its owner can free the task, with `release_task` or `finish_task`, so use a lease unless you mean that.

From a shell on the box: `printf '%s\n' '{"op":"count_notes"}' | nc 127.0.0.1 7878`.

## Watch progress
There is no wait or notify: the server never sends anything unasked. A coordinator polls `list_tasks`, which returns each task's `state`, `owner`, `version` and `lease_until`:
```
printf '%s\n' '{"op":"list_tasks"}' | nc -w 5 127.0.0.1 7878
```
`-w 5` makes `nc` close after 5 seconds without traffic. The server keeps the connection open, so the command returns about 5 seconds after the reply. Add `"state":"claimed"` to see only work in progress; on a claimed task, a `lease_until` in the past means the holder stopped renewing.

## For an agent on the box
1. Start one server per project, with its database file under the project's state directory, at login or by the process supervisor.
2. At the start of a session the agent searches notes for what it is about to touch, and at the end writes a `handoff` note. Notes are append-only: correct an earlier note with a new one.
3. Tasks are claimed with the read-then-claim step above; a `false` answer means someone else got there first or still holds the task.

Rust callers can use the `harbormaster-client` crate (`crates/client`, ADR 0021) instead of writing JSON lines. There is no authentication yet, on loopback or off it.

## Back up
On Postgres, use `pg_dump`. On Turso, stop the server first and never copy the files of a running one. If it exited 0, copy the database file. If it did not, or was killed, copy the database, its `-wal` file and its `.db-log` file together, those that exist. [RUNBOOK.md](RUNBOOK.md) has the commands.

## MCP server

`harbormaster-mcp <127.0.0.1:port>` (or `HARBORMASTER_ADDR`) speaks MCP on stdio and forwards to a running harbormaster server (ADR 0022). Eleven tools: `note_add`, `note_get`, `note_search`, `task_create`, `task_claim`, `task_renew`, `task_get`, `task_list`, `task_done`, `task_fail`, `task_release`. `task_claim` takes a lease (default 900 seconds) and takes over a claim only after its lease has expired, by the server's clock; a refusal says who holds the task and until when. `task_renew` needs the `version` that `task_claim` returned. A `harbormaster-mcp` from `0.1.0-alpha.1` does not send it, so upgrade the server and every `harbormaster-mcp` together. `task_claim` and `task_renew` reply with `lease_until`, so no `task_get` is needed to learn when the lease ends. It needs no running server to start, and after a lost connection it reconnects on the next tool call ([ADR 0038](adr/0038-mcp-reconnects.md), [ADR 0055](adr/0055-mcp-without-a-server.md)). For Claude Code, an entry in `.mcp.json` is enough:

```json
{"mcpServers": {"harbormaster": {"command": "harbormaster-mcp", "args": ["127.0.0.1:7878"]}}}
```

`harbormaster-mcp` starts and lists its tools with no server running. Each tool call connects if it has to, waits at most 5 seconds for the connection and then at most 30 seconds for the answer (ADR 0055):

- "cannot reach harbormaster at ...": nothing was sent. The next call tries again.
- "harbormaster did not answer ... within 30s": the server may still have done the write, and `harbormaster-mcp` never repeats one by itself. Look first, with `note_search`, `task_list` or `task_get`. A tool that only reads can simply be called again.
- "the server closed the connection", or an error that starts with "io:": the link broke during the call, so a write may have gone through here too.
- A `task_claim` that timed out may have taken the task. Nobody got its `version`, so do not work on that claim, even if `task_get` shows your name: another session may use the same name. Claim the task again once its lease has ended.

A Claude Code skill that tells agents when to claim, renew and write notes is in `skills/harbormaster/SKILL.md` (ADR 0023); copy it to `.claude/skills/harbormaster/` to use it.

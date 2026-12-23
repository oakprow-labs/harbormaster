# 0082. One dashboard beside the server, reached through a tunnel of its own

Status: proposed, 2026-12-23; it lets a tunnel key reach a second port and needs the owner's approval. Adds to [ADR 0070](0070-dashboard-listener.md).

## Context
The dashboard listens on loopback only, so a person on another machine needs a way to it. The keys of [TUNNEL.md](../TUNNEL.md) may reach one port, the server's. [DASHBOARD.md](../DASHBOARD.md) says how to run the dashboard, and that takes some choices.

## Decision
- **It runs on the server's machine,** and others open the page through SSH. The key of a PC gets a second [`permitopen`](https://man.openbsd.org/sshd.8#permitopen=_host:port_), for the page's port.
- **A person who only looks gets a key with the page's port alone.** It cannot reach the server's port, so it cannot change the board, which has no authentication ([ADR 0042](0042-mesh-bind-and-allowlist.md)).
- **The page has an `ssh` of its own** beside the one of the sessions. The script stays as it is and is started a second time with `-Port 7880`.
- **As a service it has a user of its own,** with systemd's [`DynamicUser=`](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html#DynamicUser=). It needs no file and no database.
- **7880 is the port in the examples.** 7878 is the server's, and 7879 is used for the trial and for a test restore.

## Rejected
- A dashboard on each PC, through the sessions' tunnel. It worked in the trial and needs no second port. But then everyone who looks must be able to reach the port that changes the board, each PC needs a Rust build, and each dashboard reads the whole list for itself.
- One `ssh` with both ports. The tunnel stops when a port is taken ([`ExitOnForwardFailure`](https://man.openbsd.org/ssh_config.5#ExitOnForwardFailure)), so another program on the page's port would cut the sessions off. Tried: `ssh` ended with "Address already in use", while with two of them the sessions' one went on.
- Running it as the `harbormaster` user: that user can open the database, so a fault in the page would reach further.
- A chapter in [RUNBOOK.md](../RUNBOOK.md): that page is for whoever runs the server, and this one is also for people who only look.

## Consequences
- Every program and user on a PC can read the page while its tunnel is up.
- A key for looking still depends on the `Match` block of TUNNEL.md: `permitopen` does not cover Unix sockets.
- On a PC with both tunnels, stopping "the tunnel" means stopping two `ssh` processes.
- The user of its own limits files and the database, not the board: the dashboard's process can reach the server's port, like every program on that machine.

Revisit: if the dashboard may one day listen on a private address with a list of allowed peers (ADR 0070), machines on the mesh need no tunnel for it. The change would be in `Listener::bind` and in section 3 of the page.

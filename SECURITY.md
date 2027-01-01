# Security policy

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub's private vulnerability
reporting:
[open a private advisory](https://github.com/oakprow-labs/harbormaster/security/advisories/new)
(Security tab, "Report a vulnerability"). Do not open a public issue, pull
request or discussion for a security problem.

Include:

- what you found and what somebody could do with it;
- the version or commit you tested, and the operating system;
- the database (Turso, Turso with `?mvcc`, or Postgres) and how the server
  listened (loopback, or a private address with `HARBORMASTER_ALLOW`);
- the request lines, tool calls or commands that trigger it. A minimal script
  or failing test is the most useful thing you can send.

Use made-up data. Leave real passwords, database URLs and board contents out.

## Supported versions

harbormaster is an early alpha and not ready for production. Only the newest
pre-release on crates.io and the latest commit on `main` are supported. Older
pre-releases get no fixes of their own, and moving to a newer one can break
things: read its release notes and back up first.

## What is in scope

The server is built to be reached only over loopback, or over a private network
by the peers you list. Released versions have no authentication. Newer code
in this repository can have a token for each machine, which no release has yet
([Tokens](docs/USAGE.md#tokens)). We care most about:

- Getting served when you should not be: a peer outside `HARBORMASTER_ALLOW`,
  or the server accepting a wildcard or public address or a range that reaches
  public addresses.
- With a list of tokens: a request served without a token of the list, or a name
  written that the token's machine may not write.
- A token that harbormaster writes into a reply, a log, an error message or the
  dashboard's page.
- A web page in a browser making the server run an operation.
- A request, a reply or a backup file that makes a program crash or hang, or
  use far more memory than its size explains. Very large input is a known limit,
  below.
- A request that runs SQL of the sender's choice, or reads or writes files.
- A database password that harbormaster writes into a reply, a log or an error
  message.
- A backup file made by `harbormaster backup` that other users can read (Linux
  and macOS).
- Breaking the board's own promises with requests, for example two live claims
  on one task, or an acknowledged write that is lost.
- `harbormaster-mcp` doing something that the tool call did not ask for.
- The dashboard changing the board, listening beyond loopback, answering a page
  under another host name, running markup from board text in the browser, or
  getting past its limits on connections.

## Known limits

These are how harbormaster works today. They are not vulnerabilities to report:

- Without a list of tokens, which only loopback permits and which is the only way
  in released versions, whoever can reach the port can read and change the whole
  board, under any name. That includes every local user on the server's machine
  and, while an SSH tunnel is up, on the machine at its other end.
- A token proves a machine, not a person or a session, and any program that can
  read its file has it. Any token can read and back up the whole board and
  change almost all of it; tokens do not limit the dashboard's page, and the
  server does not prove who it is to a client
  ([the full list](docs/USAGE.md#what-a-token-does-not-protect)).
- No TLS. Requests and replies are plain text, and so is the connection to
  Postgres. Off one machine, use a private network or an SSH tunnel that
  encrypts them.
- No limit on how many connections the server takes, so a peer that may
  connect can use up its resources.
- Not every size is bounded. The server reads request lines of at most 1 MiB,
  and `harbormaster-mcp` lines of at most 1 MiB from its standard input. But the server
  reads and builds each reply in memory, however large the board is. The client library
  reads a reply of any length unless the caller sets `set_reply_limit`, and
  waits for it unless the caller puts a timeout around the call. The `harbormaster` commands
  that ask a server, and `harbormaster-mcp`, put no size limit on a reply, and
  `harbormaster restore` puts no size limit on a backup file, which it reads into memory.
  Running out of memory only because one of these is very large is not a report.
- Board text is not filtered. Whoever can write to the board can put text in
  front of the agents that read it, including text that tries to instruct them.
- The database URL is on the server's command line, where local users can read
  it with `ps`. Keep passwords out of it, as
  [docs/RUNBOOK.md](docs/RUNBOOK.md) says.
- A backup file is not encrypted and holds every note and brief.

If one of these turns out to be worse than it reads here, report it. Ordinary
bugs and feature requests go to
[GitHub issues](https://github.com/oakprow-labs/harbormaster/issues).

How to run the server is in [docs/USAGE.md](docs/USAGE.md),
[docs/RUNBOOK.md](docs/RUNBOOK.md) and [docs/TUNNEL.md](docs/TUNNEL.md).

## What to expect

We aim to acknowledge reports and to tell you what we decide, but this is a
small project and we make no promise about response or fix times. We will
credit you in the fix if you want that.

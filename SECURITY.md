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

The server has no authentication, so it is built to be reached only over
loopback, or over a private network by the peers you list. We care most about:

- Getting served when you should not be: a peer outside `HARBORMASTER_ALLOW`,
  or the server accepting a wildcard or public address or a range that reaches
  public addresses.
- A web page in a browser making the server run an operation.
- A request, a reply or a backup file that makes a program crash or hang, or
  use far more memory than its size explains. Very large input is a known limit,
  below.
- A request that runs SQL of the sender's choice, or reads or writes files.
- A database password that harbormaster writes into a reply, a log or an error
  message.
- A backup file made by `harbormaster backup` that other users can read (Linux
  and macOS).
- A lesson shown with a claim that no line in the file of approved lessons has, or a
  request that changes that file.
- Breaking the board's own promises with requests, for example two live claims
  on one task, or an acknowledged write that is lost.
- `harbormaster-mcp` doing something that the tool call did not ask for.
- The dashboard changing the board, listening beyond loopback, answering a page
  under another host name, running markup from board text in the browser, or
  getting past its limits on connections.
- The waker, `harbormaster-waker`, which starts agents: starting a program that
  its config does not list, letting board text choose the program, its
  arguments or the name of a variable, starting more runs than its limits
  allow, starting anyone while the switch is not open, or leaving a process of
  a run's process group running after `stop --now` or the time limit.
- The run logs, `harbormaster-atif-writer` and `harbormaster-analyzer`: a secret
  left in a log or a flag in a form that
  [ADR 0165](docs/adr/0165-secrets-are-masked-before-text-is-cut.md) says is
  masked, a file of streams, logs or flags that other users can read (Linux and
  macOS), writing or deleting outside their folders, or a stream that makes
  them crash, hang or use far more memory than its size explains.

## Known limits

These are how harbormaster works today. They are not vulnerabilities to report:

- No authentication and no identity. Whoever can reach the port can read and
  change the whole board, under any name. That includes every local user on the
  server's machine and, while an SSH tunnel is up, on the machine at its other
  end. Authentication is [proposed](docs/adr/0016-authentication-proposal.md),
  not built.
- No TLS. Requests and replies are plain text, and so is the connection to
  Postgres. Off one machine, use a private network or an SSH tunnel that
  encrypts them.
- No limit on how many connections the server takes, so a peer that may
  connect can use up its resources.
- Not every size is bounded. The server reads request lines of at most 1 MiB,
  and `harbormaster-mcp` lines of at most 1 MiB from its standard input. But the server
  reads each list and search into memory, however large the board is, and writes each backup
  that somebody asks for to a temporary file of that size (`0.2.0-alpha.3` holds a backup
  in memory too, like every other reply). The client library
  reads a reply of any length unless the caller sets `set_reply_limit`, and
  waits for it unless the caller sets a limit with `connect_with_limit` or
  `set_call_limit` (both come after `0.2.0-alpha.3`) or puts a timeout around the call. The `harbormaster` commands
  that ask a server, and `harbormaster-mcp`, put no size limit on a reply, and
  `harbormaster restore` puts no size limit on a backup file, most of which is in memory
  when it goes into Turso. Running out of memory or disk only because one of these is very large is not a report.
- Board text is not filtered. Whoever can write to the board can put text in
  front of the agents that read it, including text that tries to instruct them. Lessons
  shown with a claim are the exception: a person has to approve each one, but whoever can
  write the file of approved lessons, such as an agent that runs as the same user, can too.
- The database URL is on the server's command line, where local users can read
  it with `ps`. Keep passwords out of it, as
  [docs/RUNBOOK.md](docs/RUNBOOK.md) says.
- A backup file is not encrypted and holds every note and brief.
- The waker starts agents because of what is on the board. Whoever can reach
  the board can give a listed session a task, ping it, and turn the switch on
  or off. Notes and briefs come from others, and what the agent may do with them
  is up to how you start it.
- An agent that the waker starts runs as the same user as the waker and the log
  programs. It can change their config, state and files. A program that it moves
  out of its process group is not ended.
- The raw output of a run, which the waker keeps if you ask for it, holds all
  that the agent printed, **secrets included, with nothing masked**. It stays
  until it is removed by age or size ([docs/ATIF.md](docs/ATIF.md#the-raw-output));
  without the writer, only newer runs push it out.
- Masking in the run logs cannot find every secret. Read a log before you share
  it.

If one of these turns out to be worse than it reads here, report it. Ordinary
bugs and feature requests go to
[GitHub issues](https://github.com/oakprow-labs/harbormaster/issues).

How to run the server is in [docs/USAGE.md](docs/USAGE.md),
[docs/RUNBOOK.md](docs/RUNBOOK.md) and [docs/TUNNEL.md](docs/TUNNEL.md); the
waker and the run logs are in [docs/WAKER.md](docs/WAKER.md) and
[docs/ATIF.md](docs/ATIF.md).

## What to expect

We aim to acknowledge reports and to tell you what we decide, but this is a
small project and we make no promise about response or fix times. We will
credit you in the fix if you want that.

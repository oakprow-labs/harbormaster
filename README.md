<div align="center">

# harbormaster

A local coordination board for agent swarms: agents on one machine share notes and claim tasks through one small binary and one file, so they don't step on each other or redo work. It is a developer tool, not long-term agent memory or recall.

[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18860/badge)](https://www.bestpractices.dev/projects/18860)
![Status: alpha](https://img.shields.io/badge/status-alpha-orange.svg)
![Rust 2024](https://img.shields.io/badge/rust-2024_edition-orange.svg)

[MCP clients](docs/CLIENTS.md) · [Spec](docs/SPEC.md) · [Release notes](docs/release-0.2.0-alpha.3.md) · [Roadmap](docs/roadmap.md) · [Progress](docs/PROGRESS.md) · [Releasing](docs/RELEASING.md) · [Decisions (ADRs)](docs/adr/)

</div>

> [!WARNING]
> **Alpha: not ready for production.** The API and wire format may change without notice. While it depends on the pre-release turso `0.9.0-pre.10`, the database file format is not guaranteed across turso releases, so a file written today may not open after an upgrade. The crates on crates.io are alphas; try them on your own machine, not with data you cannot lose. Before upgrading harbormaster or turso, stop the server cleanly and back up: copy the database with its `-wal` file and its `.db-log` file (the database path with its extension replaced, so `crew.db` gives `crew.db-log`), those that exist. From `0.2.0-alpha.1` the server checkpoints when stopped with Ctrl-C or `kill`, and exits 0 if that worked; `0.1.0-alpha.1` does not, so always copy all of them with it. From `0.2.0-alpha.2` you can also use `harbormaster backup`, which saves the whole board while the server runs.

## What it is

Built on turso 0.9.x (pre-release `0.9.0-pre.10` today). The line is kept current whenever the pin moves; harbormaster and crewlog keep their own version numbers, not turso's ([ADR 0017](docs/adr/0017-turso-0-9-policy.md)).

- **`crewlog`** (library): for framework builders who embed shared notes and safe task claims in their own Rust code. A `Store` trait with two backends, `TursoStore` (embedded Turso) and `PgStore` (Postgres, through `sqlx`). Five tables hold the board: append-only `notes`, `tasks` that one owner claims by version, `repo_limits` (how many tasks of a repo may be claimed at once), `task_blockers` (which tasks a task waits for) and `task_ends` (how a task had ended before it was reopened). A sixth, `schema_version`, holds one number. SQL is written once with `?` markers and rewritten to `$n` for Postgres.
- **`harbormaster`** (binary): the ready-to-run daemon; any agent, in any language, can talk to it. A minimal server that sends every write through one writer queue and answers newline-delimited JSON on a loopback TCP port.

## Install

harbormaster is an early alpha for people to try; see the warning above.

**Without Rust (Linux x86-64, from `0.2.0-alpha.3` on).** The [release page](https://github.com/oakprow-labs/harbormaster/releases) of a version has `harbormaster-<version>-x86_64-linux.tar.gz` with `harbormaster` and `harbormaster-mcp`, and its checksum file. They need glibc 2.34 or newer (for example Ubuntu 22.04, Debian 12, RHEL 9). Download both files into one folder, then:

```
sha256sum -c harbormaster-<version>-x86_64-linux.tar.gz.sha256   # must say OK
tar -xzf harbormaster-<version>-x86_64-linux.tar.gz
```

The checksum finds a damaged download. To check that the archive was built by this repository's release workflow: `gh attestation verify harbormaster-<version>-x86_64-linux.tar.gz --repo oakprow-labs/harbormaster`. There are no ready-made programs for macOS, Arm Linux or Windows yet.

**With Rust**, 1.95 or newer. Pre-release versions are only picked when you name them, so give the version:

```
cargo install harbormaster --version 0.2.0-alpha.3       # the server (binary: harbormaster)
cargo install harbormaster-mcp --version 0.2.0-alpha.3   # the MCP server for agents (binary: harbormaster-mcp)
cargo add crewlog@0.2.0-alpha.3                          # the storage library, in your own Rust code
cargo add harbormaster-client@0.2.0-alpha.3              # a small async client for the server
```

**Upgrading a database is one way.** From `0.2.0-alpha.2` it goes from schema number 2 to 6. Back up first, and stop every older server. Read the [release notes](docs/release-0.2.0-alpha.3.md) before you start: things break, every program that uses a database must be upgraded together, and no older version may open the database afterwards.

Start the server on loopback and point an MCP client at it. For Claude Code, the second line goes into the project's `.mcp.json`. Give the database as an absolute path, in a folder that exists (`/home/me` stands for yours). A path with no database there makes a new, empty board; with `./crew.db`, a server started from another folder shows such a board. Before it says `listening on`, a server newer than `0.2.0-alpha.3` says which board it serves: new or opened, where, and how much is on it. Look there if the board is empty when it should not be.

```
harbormaster turso:///home/me/crew.db 127.0.0.1:7878
{"mcpServers": {"harbormaster": {"command": "harbormaster-mcp", "args": ["127.0.0.1:7878"]}}}
```

The second line is configuration, not a shell command. Any MCP client that can start a local program should work. [docs/CLIENTS.md](docs/CLIENTS.md) has examples for OpenCode, Codex CLI, Pi, Goose, Qwen Code, Cline and Kilo Code, but only Claude Code has been tried so far. That page also says where to copy the skill that tells agents how to use the board. [docs/USAGE.md](docs/USAGE.md) has the database URLs and the wire protocol. To set up one board on one Linux machine, with a service and backups, follow [docs/ONE-MACHINE.md](docs/ONE-MACHINE.md). The server never wakes an agent; the optional `harbormaster-waker` can start one when the board has work for it ([docs/WAKER.md](docs/WAKER.md)). Two more optional programs keep a log of each such run and flag one that fails in a loop ([docs/ATIF.md](docs/ATIF.md)).

## Status

Early alpha (`0.2.0-alpha.3`, [release notes](docs/release-0.2.0-alpha.3.md)). Turso is pinned to the pre-release `0.9.0-pre.10`, because 0.8.4 does not build on current stable Rust ([ADR 0003](docs/adr/0003-turso-version-pin.md)). This release added a limit on claims per repository, tasks kept for their addressee, links between tasks, cancel and reopen, and three optional programs. Next is `0.3.0`, with no date yet: one server for several machines ([ADR 0054](docs/adr/0054-release-order.md)). How to run harbormaster is in [docs/USAGE.md](docs/USAGE.md), which says at the top which version it describes.

<p align="center">
  <a href="docs/PROGRESS.md"><img src="https://raw.githubusercontent.com/oakprow-labs/harbormaster/main/docs/progress/score.svg" alt="Progress score, from docs/PROGRESS.md"></a>
</p>

**Next release**, as declared on `docs/PROGRESS.md`: only the rows tagged with it. The 0.2.0 milestone, with all of its alphas, is done but for the rows that the whole map shows as partial.

<p align="center">
  <a href="docs/PROGRESS.md">
    <picture>
      <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/oakprow-labs/harbormaster/main/docs/progress/map-release-light.svg">
      <img src="https://raw.githubusercontent.com/oakprow-labs/harbormaster/main/docs/progress/map-release-dark.svg" alt="Progress map for the next release: one tile per feature of docs/PROGRESS.md in that release, coloured by state" width="900">
    </picture>
  </a>
</p>

**The whole path (every planned release, through 1.0.0)**: every row of the table. Rows after 0.4.0 are tentative.

<p align="center">
  <a href="docs/PROGRESS.md">
    <picture>
      <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/oakprow-labs/harbormaster/main/docs/progress/map-light.svg">
      <img src="https://raw.githubusercontent.com/oakprow-labs/harbormaster/main/docs/progress/map-dark.svg" alt="Progress map: one tile per feature of docs/PROGRESS.md, coloured by state" width="900">
    </picture>
  </a>
</p>

States: verified (a test checks it against a reference independent of the code: a closed-form value, exact arithmetic, or values worked by hand), unchecked (the code exists, but its tests only check it against itself), partial, broken, missing. Each row of [docs/PROGRESS.md](docs/PROGRESS.md) cites its tests, and the map and the score are generated from it by `scripts/progress_map.py`.

## Roadmap

The order is `0.2.0-alpha.1`, `0.2.0-alpha.2`, `0.2.0-alpha.3`, `0.3.0` (before it, a second machine runs the same build locally), and later `1.0.0-alpha` when the formats are ready to be locked ([ADR 0054](docs/adr/0054-release-order.md)). The checklist for `0.2.0-alpha.1` is [docs/plan-0.2.0-alpha.1.md](docs/plan-0.2.0-alpha.1.md) and the milestones are in [docs/roadmap.md](docs/roadmap.md): ✅ done, 🚧 in progress, 🔜 planned.

```mermaid
flowchart LR
    subgraph crewlog["crewlog (storage library)"]
        c1["0.2.0 (alphas)<br/>Store, Turso, Postgres, MVCC, claim leases with a default end ✅<br/>alpha.1, alpha.2 and alpha.3 releases ✅<br/>alpha.2: snapshot and restore, notes on a task, schema number ✅<br/>alpha.3: claim limits, links, cancel and reopen ✅"] --> c5["0.5.0 (tentative)<br/>indexes 🔜"]
        c5 --> c6["0.6.0 (tentative)<br/>vectors 🔜"]
        c6 --> c7["0.7.0 (tentative)<br/>C ABI, bindings 🔜"]
        c7 --> c9["0.9.0 (tentative)<br/>API freeze, release candidate 🔜"]
        c9 --> c10["1.0.0 🔜"]
    end
    subgraph harbormaster["harbormaster (server)"]
        h1["0.2.0 (alphas)<br/>writer queue, JSON lines, checkpoints, lease operations, client library, MCP server, Claude Code skill ✅<br/>alpha.1, alpha.2 and alpha.3 releases ✅<br/>alpha.2: backup command, task briefs, notes on a task, Windows check ✅<br/>alpha.3: claim limit, task addressees, task links, cancel and reopen, waker, run logs ✅"] --> h3["0.3.0<br/>one server, a second machine, a token per machine 🔜"]
        h3 --> h4["0.4.0<br/>rest of authentication 🔜"]
        h4 --> h8["0.8.0 (tentative)<br/>public-network listening 🔜"]
        h8 --> h9["0.9.0 (tentative)<br/>API freeze, release candidate 🔜"]
        h9 --> h10["1.0.0 🔜"]
    end
    c1 --> h1
    classDef current fill:#1f8a3b,stroke:#145c27,stroke-width:3px,color:#fff
    class c1,h1 current
```

What each alpha adds is in its release notes: [`0.2.0-alpha.3`](docs/release-0.2.0-alpha.3.md), [`0.2.0-alpha.2`](docs/release-0.2.0-alpha.2.md), [`0.2.0-alpha.1`](docs/release-0.2.0-alpha.1.md). The milestones marked tentative are guesses. The 0.2.0 boxes are highlighted.

## Working on it

Decisions are numbered files in [docs/adr/](docs/adr/). The spec is [docs/SPEC.md](docs/SPEC.md); the rules for the data model, the Store contract and the backends are there. Tests are written first, and every PR passes `cargo fmt`, `cargo clippy -- -D warnings` and the tests, with the Postgres tests run against a real server in CI. Once a week the OpenSSF Scorecard checks how the repository is set up ([ADR 0074](docs/adr/0074-openssf-scorecard.md)); no merge waits for it.

Report a security problem privately, as [SECURITY.md](SECURITY.md) says; bugs and feature requests go to [GitHub issues](https://github.com/oakprow-labs/harbormaster/issues).

## Licence

harbormaster is open source, under two licences:

| What | Licence |
|---|---|
| `harbormaster-client`, the Rust client library (`crates/client`) | [Apache License 2.0](https://github.com/oakprow-labs/harbormaster/blob/main/crates/client/LICENSE) (`Apache-2.0`) |
| Everything else, including `crewlog`, the server, `harbormaster-mcp`, the dashboard, the waker and the skill | [GNU Affero General Public License, version 3 only](https://github.com/oakprow-labs/harbormaster/blob/main/LICENSE) (`AGPL-3.0-only`) |

- **AGPL:** you may use, change and share it, also for money. If you share it, or a program that includes it, you must offer the source of that whole work under the AGPL. If you change it and let people use your version over a network, you must offer them its source.
- **Apache:** you may use the client, also in closed products. Copies keep the licence and notices, and changed files say that they were changed. The licence includes a patent grant, which ends for whoever sues over patents in the work.

The client's own tests use the server and `crewlog` as development dependencies. A program that depends on the client does not get them.

The licence texts decide; this summary does not change them. [NOTICE](https://github.com/oakprow-labs/harbormaster/blob/main/NOTICE) has the copyright notice. For other terms, companies can write to helm@tiphyslabs.com.

Versions released before this licence change, and every commit before it, stay under the licences they carried: `0.1.0-alpha.1` under the [Apache License 2.0 with Anti-Hypocrite Exclusion](https://github.com/oakprow-labs/harbormaster/blob/v0.1.0-alpha.1/LICENSE), and `0.2.0-alpha.1` under [PolyForm Small Business or PolyForm Noncommercial](https://github.com/oakprow-labs/harbormaster/blob/v0.2.0-alpha.1/NOTICE).

---

Oakprow™ is the software arm of [Tiphys Labs™](https://github.com/tiphyslabs). See [TRADEMARKS.md](https://github.com/oakprow-labs/harbormaster/blob/main/TRADEMARKS.md).

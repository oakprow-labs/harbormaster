# Contributing

The current list of work is [docs/plan.md](docs/plan.md).

Outside contributions are not open yet: only collaborators can open pull requests here.

## Bugs and features

Report a bug or ask for a feature in [GitHub issues](https://github.com/oakprow-labs/harbormaster/issues). For a bug, say which version or commit you ran, the database (Turso or Postgres), what you did, what you expected and what happened. Report a security problem privately instead, as [SECURITY.md](SECURITY.md) says.

## Checks

CI runs these on a pull request ([ci.yml](.github/workflows/ci.yml)):

```sh
python3 scripts/progress_map.py --check
(cd scripts && python3 -m unittest test_progress_map)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check licenses bans sources
HARBORMASTER_REQUIRE_PG=1 cargo nextest run --workspace --profile ci
cargo test --doc --workspace
```

`HARBORMASTER_REQUIRE_PG=1` makes the Postgres tests fail instead of being skipped when no server is named ([below](#postgres-for-the-tests)). `cargo deny` and `cargo nextest` are [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) and [cargo-nextest](https://nexte.st). On a pull request that changes only `docs/` or top-level Markdown files, CI skips the tests.

Other workflows run on some pull requests too, and `ci.yml` does not wait for them: [Windows](.github/workflows/windows.yml) and [Linux on Arm](.github/workflows/linux-arm.yml) unless only `docs/` or top-level Markdown files change, [macOS](.github/workflows/macos.yml) on such code changes in pull requests into `main`, and [Binaries](.github/workflows/binaries.yml) when the release workflow or its scripts, `Cargo.toml`, `Cargo.lock`, a crate's `Cargo.toml` or `deny.toml` change.

Each change that adds behaviour comes with its tests, written first, as [docs/SPEC.md](docs/SPEC.md) says.

## Postgres for the tests

The Postgres tests run only if `HARBORMASTER_TEST_PG_URL` names a server, and they need the `psql` client. `scripts/pg-local.sh start` starts a throwaway server and prints its URL.

**The script does not work on Linux on Arm.** It needs the Python package `pgserver`, which has [no build for that](https://pypi.org/project/pgserver/0.1.4/#files). Use the Postgres image from CI, which [has one](https://hub.docker.com/_/postgres/tags?name=19.0-alpine):

```sh
docker run --rm -d --name harbormaster-pg -e POSTGRES_PASSWORD=postgres -p 127.0.0.1:5432:5432 postgres:19.0-alpine
export HARBORMASTER_TEST_PG_URL=postgres://postgres:postgres@localhost:5432/postgres
```

`docker stop harbormaster-pg` stops the server and deletes its data. Nobody has tried these commands on an Arm machine yet.

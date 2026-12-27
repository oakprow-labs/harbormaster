# 132. A nightly run repeats the crash and timing tests

Status: proposed, 2026-12-26; the workflow needs the owner's approval.

## Context

The server must not lose or duplicate work. Its risks are crashes and timing, and one CI pass can miss them: a "database busy" failure and two race tests failed on Windows only now and then.

## Decision

- `nightly.yml` tests one pinned commit of `gpullela/dev`: the full suite once in release on Postgres 18.7 and 19.0; whole test files for the store, crashes, races, busy, checkpoints, stops, restores and long reads repeated for 30 minutes on Turso, both Postgres versions and, in part, Windows; and cargo-mutants on the source changed since the last mutated head.
- Repeats use nextest's `--stress-duration` with no retries. One failure in any round makes the night red.
- The repeated files are listed in `scripts/`, read from the tested commit.
- Linux repeats in release, as users run it. Windows repeats in debug, where the failures showed.
- Surviving mutants are listed on the issue and do not make the night red. Mutants run the tests of the whole workspace, since the server's tests cover the store.
- Each mutant has a fixed limit of 900 s and stops at its first failure. cargo-mutants times its baseline on the changed packages alone, so a limit derived from it is far shorter than the workspace suite and reports caught mutants as timeouts.
- The mutation base is the head of the last scheduled run whose report read a result from every shard, named by an artifact; without one, 24 hours ago. A shard stopped at its time cap counts: its untried mutants are dropped, and the run summary says how many were tried.
- The report reads job results and artifacts. A failed upload does not fail a job. The report fails only when it cannot write a failure or a survivor to the issue.
- No repository variable, secret or setting is needed.

## Rejected

- A `nightly-good` tag required for PRs into `main`: not before the run has proved reliable. It also needs write access to the contents.
- A time limit as a multiple of the baseline: see above.
- Running the whole workspace unmutated in every shard first: it costs a full suite per shard, and the suite job already runs the same commit. The author's own.
- Keeping the base where it was after a capped shard: the change to mutate would grow every night, be capped again and never catch up. The author's own.
- The repeat filter in the workflow file: a schedule takes that file from `main` while testing `gpullela/dev`, so a renamed test file would turn every night red until the next release.
- Reading results from job logs: running only the report again cannot read the logs of jobs from the first attempt, as another of our repositories showed.
- A shell loop around nextest: its own stress option already runs every round and ends red. The author's own.
- Survivors only in the run summary: nobody would see them. The author's own.

## Consequences

- `ci.yml` does not run `scripts/test_nightly.py`; the nightly does.
- cargo-mutants' baseline covers only the changed packages. A test of another package that fails in its copy of the unmutated tree makes mutants count as caught, and nothing says so.
- A survivor listed one night is not listed again once the base has moved past it.
- After a large merge the shards reach their 75 minute cap and some mutants are never tried. On an otherwise green night only the run summary says so.
- `?mvcc` is repeated only where a test covers it; the reliability file runs on plain Turso or Postgres.
- A schedule and a run by hand both need the file on `main`.
- Revisit: if the workspace suite nears 400 s alone; raise `--timeout` in `scripts/nightly.py`.
- Revisit: if capped shards turn out to be common; raise the number of shards or the cap in `nightly.yml`.
- Revisit: once the run has been steady for a while, consider requiring a good night for PRs into `main`; that changes the workflows.

## Sources

- [nextest stress tests](https://nexte.st/docs/features/stress-tests/) and `cargo nextest run --help` of 0.9.152.
- [cargo-mutants on incremental testing of a diff](https://mutants.rs/in-diff.html) and [on timeouts](https://mutants.rs/timeouts.html).
- GitHub on [events that trigger workflows](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#workflow_dispatch).

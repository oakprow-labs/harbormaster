# Contributing

The current list of work is [docs/plan.md](docs/plan.md).

Outside contributions are not open yet: only collaborators can open pull requests here.

## Postgres for the tests

The Postgres tests run only if `HARBORMASTER_TEST_PG_URL` names a server, and they need the `psql` client. `scripts/pg-local.sh start` starts a throwaway server and prints its URL.

**The script does not work on Linux on Arm.** It needs the Python package `pgserver`, which has [no build for that](https://pypi.org/project/pgserver/0.1.4/#files). Use the Postgres image from CI, which [has one](https://hub.docker.com/_/postgres/tags?name=19.0-alpine):

```sh
docker run --rm -d --name harbormaster-pg -e POSTGRES_PASSWORD=postgres -p 127.0.0.1:5432:5432 postgres:19.0-alpine
export HARBORMASTER_TEST_PG_URL=postgres://postgres:postgres@localhost:5432/postgres
```

`docker stop harbormaster-pg` stops the server and deletes its data. Nobody has tried these commands on an Arm machine yet.

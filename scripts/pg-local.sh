#!/usr/bin/env bash
# Start or stop a throwaway, local-only Postgres for tests (pgserver, unix socket, dummy data).
# Usage: scripts/pg-local.sh start|stop   -- start prints the connection URL.
set -euo pipefail
VENV="${PGVENV:-${TMPDIR:-/tmp}/harbormaster-pgvenv}"
DATA="${PGDATA_DIR:-${TMPDIR:-/tmp}/harbormaster-pg-data}"
PY="$VENV/bin/python"
[ -x "$PY" ] || { echo "no pgserver venv at $VENV: uv venv $VENV && uv pip install --python $PY pgserver" >&2; exit 1; }
case "${1:-}" in
  start)
    "$PY" - "$DATA" <<'PY' 2>/dev/null
import sys, pgserver
uri = pgserver.get_server(sys.argv[1], cleanup_mode=None).get_uri()
print(uri.replace("postgres:@/", "postgres@localhost/"))
PY
    ;;
  stop)
    "$PY" - "$DATA" <<'PY' 2>/dev/null
import sys, pgserver
pgserver.get_server(sys.argv[1], cleanup_mode="delete").cleanup()
PY
    ;;
  *) echo "usage: $0 start|stop" >&2; exit 2 ;;
esac

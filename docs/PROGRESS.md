# Progress

States: verified (tested and reviewed), peer-checked, unchecked, partial, broken, missing. The progress map in the README is generated from this file by `scripts/progress_map.py`; run it and commit the SVGs in the same PR as any change here.

| Area | Feature | State |
|---|---|---|
| crewlog | `numbered_placeholders` | verified |
| crewlog | `Store` trait (spike C schema) | unchecked |
| crewlog | Turso backend (notes, tasks) | unchecked |
| crewlog | `connect(url)`: Turso and SQLite URLs | unchecked |
| crewlog | Turso: bounded retries by error type | unchecked |
| crewlog | Turso: checkpoints and WAL-size test | unchecked |
| crewlog | Note search: literal keywords and explicit patterns | unchecked |
| crewlog | Turso: MVCC opt-in | unchecked |
| crewlog | Postgres backend (`PgStore`, sqlx) | unchecked |
| harbormaster | Minimal server (JSON lines over loopback TCP) | unchecked |
| harbormaster | Writer queue | unchecked |
| docs | Spec, plan and ADRs | unchecked |
| docs | Progress map and roadmap | unchecked |

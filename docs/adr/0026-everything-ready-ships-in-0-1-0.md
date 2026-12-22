# 0026. Everything ready ships in 0.1.0

Status: accepted, 2026-12-21 (GP chose option 1). Its release versions are replaced by [ADR 0054](0054-release-order.md), 2026-12-22.

## Context
The roadmap tagged claim leases 0.2.0 and the client library, MCP server and skill 0.3.0, while all of them are already on main, which carries `0.1.0-rc.1`. Nothing has been published at any version, so no release exists that lacks them.

## Decision
Leases, the lease operations over the wire, the client library, the MCP server and the skill belong to 0.1.0. Release candidates `0.1.0-rc.N` carry them, and `0.1.0` follows standard semver once the turso condition in ADR 0017 is met. The roadmap, `PROGRESS.md` milestone column and README diagram are relabelled. Roadmap numbering resumes at 0.4.0 (authentication); 0.2.0 and 0.3.0 are not used.

## Rejected
- Cutting 0.1.0 before leases and shipping 0.2.0 and 0.3.0 later: it would mean branching or reverting merged work for a release nobody has used, and two extra release steps.

Revisit: if 0.1.0 is cut before everything is tested (the MCP server still needs a run with Claude Code and one other harness), move the untested rows back to the next milestone; the change is the milestone column in `PROGRESS.md` and the roadmap rows.

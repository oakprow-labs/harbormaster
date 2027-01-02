# 213. The tunnel trial fails on what it cannot use instead of ending in a traceback

Status: accepted, 2027-01-02.

## Context
`scripts/tunnel_trial.py check` reads the calls that earlier runs recorded, one JSON object per line. A missing file, or a line that was cut off or was not a record, ended it in a Python traceback. So did a `harbormaster-mcp` that was missing or had ended, in `check` and in the steps.

## Decision
A line counts as a record when it is a JSON object with `tool`, `args`, `outcome` and `reply`, the four fields `check` reads. Any other line is a failure that names the file and the line. The other lines are still checked against the board. A file that cannot be read is a failure too.

An OSError during a step is a failure of that step. It covers a program that cannot be started or no longer reads, and a record file that cannot be written, so the message names both.

## Rejected
- Stopping at the first broken line (author's own): the calls after it would go unchecked.
- Skipping broken lines with only a warning (author's own): a lost call could then end in `PASS check`.
- Validating the tool name and the types of every argument and reply (author's own): it repeats the MCP tools' schema in the script, and only the script writes the file.
- Checking the shape of each reply from `harbormaster-mcp` (author's own): a much larger change for a program built from the same repository.

## Consequences
- A record that was edited by hand and has wrong values inside can still end in a traceback.
- A file cut exactly between two lines, or emptied, is not noticed.
- A reply of the wrong shape can still end in a traceback.

Revisit: if something other than this script writes the record, or people edit it by hand; validate the fields in `read_record`. Cheap to change.

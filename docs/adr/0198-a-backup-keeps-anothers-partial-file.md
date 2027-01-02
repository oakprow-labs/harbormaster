# 198. Only the publishing step removes the partial file once it has run

Status: accepted, 2027-01-02.

## Context

A backup writes `<file>.partial` and then gives it its name. If only the sync of the directory failed, the command removed `<file>.partial` again, although by then the name could belong to another backup to the same file.

## Decision

`backup` removes the partial file only after an error while fetching or checking. The publishing step removes it on its own paths, and nothing removes it after that step. The step is passed to a private function, so a test can make it fail.

## Rejected

A flag in `backup` that says publishing has begun: it leaves no way to make publishing fail in a test without a race. A test that wins the race with a long chain of links: it hangs where a path may pass through fewer links.

## Consequences

- The new test replaces `publish`, so it guards the caller and not the steps inside `publish`.
A new way for publishing to fail has to remove the partial file itself.

Revisit: if each backup gets a partial name of its own, `backup` can remove it after any error; the change is in `backup` and `publish` in `commands.rs` and is cheap to reverse.

# 0075. A changelog written once per release

Status: proposed, 2026-12-23.

## Context
What a release changed is told in a different place each time: `0.2.0-alpha.1` has a [notes file](../release-0.2.0-alpha.1.md), `0.1.0-alpha.1` only its [release page](https://github.com/oakprow-labs/harbormaster/releases/tag/v0.1.0-alpha.1) on GitHub. No page lists every release, and none says what is merged but not released yet.

The usual habit, where each pull request adds its own line under Unreleased, makes open pull requests conflict, because they all add at the same place. GitLab [had this problem](https://about.gitlab.com/blog/solving-gitlabs-changelog-conflict-crisis/), and avoiding it is a reason the tool [towncrier](https://towncrier.readthedocs.io/en/stable/) gives for itself.

## Decision
- `CHANGELOG.md` at the root covers the four published crates, which share one version. Its layout is [Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/).
- It is written once per release, in the pull request that sets the version and adds the notes file (for `0.2.0-alpha.1` that was #71). No other pull request changes it, except one that only corrects it. A feature pull request says what it changes for a user in its own description.
- That release pull request:
  1. goes through the pull requests merged since the last tag and fills the groups (Added, Changed, Fixed, Removed and so on) from their descriptions and the notes, checking each line against the code;
  2. marks what breaks, gives every line its pull request, and leaves out what no user notices;
  3. turns Unreleased into the version with the day planned for the tag, in UTC, links the notes file, and starts an empty Unreleased (if the tag comes on another day, the date is corrected afterwards);
  4. updates the compare links at the bottom; the new one opens once the tag exists.
- The notes file stays. It has the upgrade steps and the test runs; the changelog has one line per change and links to it.
- `0.1.0-rc.1` has no entry of its own. It was a version number on `main`, with no release page and nothing on crates.io. Its changes are listed under `0.1.0-alpha.1`, the first release.

## Rejected
- A line in every pull request, as Keep a Changelog suggests with its Unreleased section: the conflicts above.
- One small file per pull request, put together at the release (what GitLab chose, and what towncrier does). It avoids the conflicts, but adds a tool or script and a rule for every pull request. One person's read through the list is enough at this size.
- Building the file from commit and merge titles. Keep a Changelog [calls it a bad idea](https://keepachangelog.com/en/1.1.0/): a commit records a step in the code, a changelog entry what a user will notice.
- GitHub release pages alone. They can only be read on GitHub, and the text there so far is a list of titles.

## Consequences
- Between releases the Unreleased list can be behind. Its heading links to the comparison of the last tag with the development branch, which is not. The first version of the file lists what was merged by 2026-12-23.
- A pull request with a vague description makes the release step slower, and a change can be missed. A missed line is added later, in a pull request that only corrects the file.

Revisit: if the release step takes too long or misses changes, use one file per pull request; that adds a folder and a script, and the file itself stays as it is.

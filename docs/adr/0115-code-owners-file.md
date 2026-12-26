# 115. A code owners file that covers itself

Status: accepted, 2026-12-26.

## Context

The rules of `main` ask for a code owner's approval, but there was no `CODEOWNERS` file, so that rule had nothing to check. One approval was still needed. GitHub reads the file from the [base branch](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/customizing-your-repository/about-code-owners) of a pull request, and the last matching line wins.

## Decision

- `.github/CODEOWNERS` names `@gpullela` for every file.
- The lines for `.github/`, the workflows and the file itself stand last, so that a line added above them cannot give these to somebody else.
- The ruleset of `main` asks for a code owner's approval. That of `gpullela/dev` does not: what is merged there reaches `main` only through a pull request that the owner approves.

## Rejected

- Code owner reviews on `gpullela/dev`: with an owner for every file, every small fix would wait for the owner.
- A push ruleset that refuses pushes to these paths: GitHub offers it for [private and internal repositories](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/creating-rulesets-for-a-repository) only, and this one is public.
- Naming only `.github/` in the file: a second person with write access could then approve any other change into `main`.

## Consequences

- The file asks for reviews. The ruleset of `main` enforces them. It is not in the repository, and only an administrator can change it.
- A change to `.github/` can be merged into `gpullela/dev` without the owner. If that should end, the ["Required reviewers" rule](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/available-rules-for-rulesets) can ask a team for file patterns.
- An owner without write access is ignored by GitHub.

Revisit: when somebody else gets write access or should own a part of the code; add a line above the last block.

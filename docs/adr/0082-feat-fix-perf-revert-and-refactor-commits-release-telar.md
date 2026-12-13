# ADR 0082. feat, fix, perf, revert and refactor commits release telar

## Status

Accepted. 2026-12-13, outcome c-000619 for #544. Amends [ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §1.

## Context

[ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §1 says a green push to main releases telar, but it names no commit types. release-please opens a release PR only when the notes it would write are not empty (`changelogEmpty` in `strategies/base`, "No user facing commits found"). It writes those notes only from the types that `changelog-sections` does not hide. `release-please-config.json` had no `changelog-sections`, so release-please used its default list, which hides `refactor`. A merged refactor outcome therefore waited for an unrelated releasable commit before it shipped.

## Decision

1. **These non-breaking commit types release telar:** `feat`, `fix`, `perf`, `revert` and `refactor`. A non-breaking `refactor` is a patch, like a `fix`, and its notes go under a visible `### Refactoring` section.
2. **These commit types never release telar on their own when they are not breaking:** `chore`, `docs`, `style`, `test`, `build` and `ci`. A range with only non-breaking commits of these types gets no release PR, so the docs-only rule and the `chore(main)` release commits behave as before.
3. **A breaking commit of any type releases telar with a major bump.** release-please keeps a hidden type in the notes when the commit is breaking (`!` or a `BREAKING CHANGE` note) and writes a `### ⚠ BREAKING CHANGES` section, so a lone `docs!` or `refactor!` commit proposes a release PR from 6.40.0 to 7.0.0. This was already so before this ADR. `bump-minor-pre-major` and the major guard of [ADR 0064](0064-one-reusable-release-workflow-merges-release-and-workflow-prs-with-github-token.md) govern that release.
4. **`release-please-config.json` holds the list.** Its `changelog-sections` repeats the default list of the release-please library that the pinned `release-please-action` bundles (v5.0.0 bundles release-please 17.6.0, whose list is in `src/util/filter-commits.ts`). It changes one entry: `refactor` is visible under the section `Refactoring`. The key replaces the whole default list, so every other entry stays as the library has it.
5. **`scripts/ci-lint.sh` guards the list.** It works out the visible types the way release-please does: from `changelog-sections`, or from the library's default list when the key is absent. It fails unless the visible types are exactly the five in §1 and `refactor` is under `Refactoring`.

## Consequences

- A merged non-breaking refactor proposes a release PR and a patch release on its own.
- A release-please upgrade that changes its default list does not change telar's list. Change `changelog-sections` and the ci-lint rule together.
- telar-guild runs telar's `ci-lint.sh` on its own workflows with telar's config, so this rule does not read guild's config. Guild's release types are its own decision.

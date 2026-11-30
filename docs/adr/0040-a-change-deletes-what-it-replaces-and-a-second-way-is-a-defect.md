# ADR 0040: A change deletes what it replaces and a second way is a defect

## Status

Amended.

Accepted. User, 2026-11-29.

## Decision

Every change deletes what it replaces in the same pull request. A second way to
do one thing is a defect, in code and in tooling.

In tooling, a new check is a step inside an existing `just` recipe
(`fmt-check`, `lint`, `test`, or `hygiene`), never a new recipe. The CI matrix
in [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) runs the same
recipes as `just check`.

`just hygiene` runs [`scripts/just-recipes.sh`](../../scripts/just-recipes.sh)
to compare every recipe, private ones included (`just --dump --dump-format json`),
against the committed allowed list in
[`scripts/just-recipes.txt`](../../scripts/just-recipes.txt). An extra recipe
fails the check. A removed recipe leaves the list in the same pull request. The
allowed list may only shrink against the base branch.

Code deletions remain a review check because static analysis cannot decide what
a change replaces.

## Amended

[ADR 0052](0052-ci-time-has-a-budget-and-a-ratchet.md) adds `budget-ci`, the CI time gate, as the one recipe outside `just check`.

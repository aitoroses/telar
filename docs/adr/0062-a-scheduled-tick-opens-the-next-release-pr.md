# ADR 0062: A scheduled tick opens the next release PR

## Status

Accepted. 2026-12-06, outcome c-000465 (design f-016659, accepted by the lead in f-016676). Amends [ADR 0061](0061-a-scheduled-tick-reconciles-a-pending-release.md) §1.

## Context

release-please refuses to open a release PR while a merged release PR is still labelled `autorelease: pending`. The push run that merges a pending release PR therefore skips release-please, and the cut that tags the release comes later, from the dispatched cut run. Under [ADR 0061](0061-a-scheduled-tick-reconciles-a-pending-release.md) the tick runs only the reconcile step. So a commit that lands while a release PR is pending gets no release PR until another push to main. On 2026-12-06, telar#418 merged as `c9787889` while 0.22.0 was pending: push run 47701716025 skipped release-please, and tick 47702716405 ran only the reconcile step, so no 0.22.1 release PR was opened.

## Decision

1. **One step finds a pending release, for the push run and the tick.** The step `Find a merged release PR not yet cut` looks up the merge commit of a merged release PR still labelled `autorelease: pending`. On a tick it runs after `Reconcile a pending release`, so a release the tick has just dispatched still counts as pending until its cut tags it.
2. **A tick with nothing pending runs release-please in PR mode.** release-please runs with `skip-github-release: true` on a push whose gate passed and on every tick, each only when no merged release is pending. It opens or updates the one release PR for the releasable commits since the latest release tag, and it opens nothing when there are none. release-please decides from conventional commits, with no rule of ours.
3. **A tick never merges and never cuts.** The merge step runs only on push, so merging still needs a push whose `ci.yml` passed and that is main's head ([ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §2). Cuts still happen only in the dispatched cut run.
4. **The bound.** A commit that lands while a merged release PR waits for its cut gets its release PR at the first tick after the cut tags: at most 10 minutes, plus GitHub's delay in starting schedule runs.

## Consequences

- No release PR waits for a push to main. The PR a tick opens still merges on the next push to main whose `ci.yml` passed.
- There is at most one release PR: release-please always uses its one branch, `release-please--branches--main--components--telar`. When a tick and a push run race to create it, one create call fails with 422 and the next run updates the same PR.
- The tick still runs on `ubuntu-latest` with `GITHUB_TOKEN` alone, and its job still exits after a few API calls when release-please has nothing to change.

## Amended

[ADR 0063](0063-release-pr-mode-runs-on-one-serialized-path.md) amends §3. A tick runs the push run's procedure in the same concurrency group, and merges the open release PR when `ci.yml` passed on main's head and that commit is still main's head.

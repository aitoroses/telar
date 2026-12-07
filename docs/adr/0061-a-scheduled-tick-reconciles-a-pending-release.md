# ADR 0061: A scheduled tick reconciles a pending release

## Status

Accepted. 2026-12-06, outcome c-000441 (design f-015682, accepted by the lead in f-015740). Amends [ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §4.

## Context

[ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §4 leaves a merged release PR still labelled `autorelease: pending` to the next push run. All runs of `release.yml` for main share one concurrency group. A queued run for the release merge's first parent can be replaced by the run for a later push. If that later push's `ci.yml` passes while the parent's `ci.yml` is still running, the surviving run checks the parent once, finds it pending and exits. The release then waits for another push to main or a hand dispatch. Each fix that reacts to one more event opens another replacement race.

## Decision

1. **A schedule run every 10 minutes cuts a merged release that is still pending.** `release.yml` runs on `cron: "*/10 * * * *"`, the cadence of guild's pin job. The run looks up a merged release PR still labelled `autorelease: pending`. When there is one and `ci.yml` passed on its merge commit's first parent, it dispatches the cut on `release-cut/<merge commit>` as [ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §3 describes. It does nothing else: it merges no open release PR, builds nothing, publishes nothing and uploads nothing.
2. **One dispatch rule serves both paths.** `scripts/release-cut.sh` holds the dispatch rule of ADR 0060 §4. The push run calls it with the merge commit, and the schedule run calls it with none, so it takes the merge commit of the pending release PR itself. `scripts/release-cut-test.sh` runs it against a fake `gh` as a step of `just test`, including a push run that overlaps a tick, a stale tick that overlaps the next release, and a cleanup that another run already did or that fails.
3. **The rule, step by step, and its only ref mutations.** A push run and a tick can overlap because they sit in different concurrency groups, so each step is safe to run twice at once.
   1. Create `refs/heads/release-cut/<merge commit>` at the merge commit. When it already exists, reuse it. This is the only ref the rule creates.
   2. Delete a `release-cut/<commit>` ref only when `<commit>` is a strict ancestor of the selected merge commit, an earlier release merge. The selected merge's ref and every ref at a newer or unrelated commit stay. This is the only ref the rule deletes, and it replaces ADR 0060 §4's "creating a new `release-cut/` branch deletes the older ones". Cleanup never blocks the dispatch: a delete that fails, such as one for a ref an overlapping run already deleted, and a listing that fails each leave a line in the step summary, and the run goes on to the next step.
   3. Stop when a run is active on the ref.
   4. Stop unless `ci.yml` on the merge commit's first parent concluded `success`.
   5. Read the pending release PRs again and stop unless the merge commit is still one of them.
   6. Dispatch `release.yml` on the ref.
4. **A schedule run has its own concurrency group.** Its group is `release-schedule`, not main's `release-refs/heads/main`, so a tick can never replace a queued push run. Ticks may replace each other, which loses nothing because each tick starts from the current state.
5. **The bound.** A merged release PR left pending waits at most one tick after `ci.yml` turns green on its first parent: 10 minutes, plus GitHub's delay in starting schedule runs.
6. **It never cuts twice and never cuts on a red or pending parent.** A run dispatches nothing while `ci.yml` on the first parent is failed, cancelled, pending or missing, nothing while a cut runs on the ref, and nothing for a merge that is no longer pending, so a stale tick for the last release never dispatches it again. The cut run still cuts only while the PR is labelled `autorelease: pending`. release-please relabels it `autorelease: tagged` when it creates the release, and cut runs on one ref share a concurrency group, so a second dispatched run waits and then cuts nothing.

## Consequences

- No release waits for a push run to survive main's concurrency group, and no release needs a hand dispatch.
- The schedule runs on `ubuntu-latest` with `GITHUB_TOKEN` alone: no paid or larger runner and no secret.
- A tick costs one short job every 10 minutes, and that job exits after a few API calls when nothing is pending.

## Amended

[ADR 0062](0062-a-scheduled-tick-opens-the-next-release-pr.md) amends §1. When no merged release is pending, a tick also runs release-please in PR mode, so a commit that lands while a release is pending gets its release PR without another push. A tick still merges nothing and cuts nothing.

[ADR 0063](0063-release-pr-mode-runs-on-one-serialized-path.md) amends §4. A tick now shares main's concurrency group `release-${{ github.ref }}` and runs the push run's procedure, so release-please never runs in PR mode between a release merge and its tag.

[ADR 0064](0064-one-reusable-release-workflow-merges-release-and-workflow-prs-with-github-token.md) amends §2. The dispatch rule is the run script of the step `dispatch` in `release-pr.yml`, and `scripts/release-cut.sh` is gone. `scripts/release-cut-test.sh` extracts that script and runs it against the fake `gh`.

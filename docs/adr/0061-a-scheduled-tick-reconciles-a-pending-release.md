# ADR 0061: A scheduled tick reconciles a pending release

## Status

Accepted. 2026-12-06, outcome c-000441 (design f-015682, accepted by the lead in f-015740). Amends [ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §4.

## Context

[ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §4 leaves a merged release PR still labelled `autorelease: pending` to the next push run. All runs of `release.yml` for main share one concurrency group. A queued run for the release merge's first parent can be replaced by the run for a later push. If that later push's `ci.yml` passes while the parent's `ci.yml` is still running, the surviving run checks the parent once, finds it pending and exits. The release then waits for another push to main or a hand dispatch. Each fix that reacts to one more event opens another replacement race.

## Decision

1. **A schedule run every 10 minutes cuts a merged release that is still pending.** `release.yml` runs on `cron: "*/10 * * * *"`, the cadence of guild's pin job. The run looks up a merged release PR still labelled `autorelease: pending`. When there is one and `ci.yml` passed on its merge commit's first parent, it dispatches the cut on `release-cut/<merge commit>` as [ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §3 describes. It does nothing else: it merges no open release PR, builds nothing, publishes nothing and uploads nothing.
2. **One dispatch rule serves both paths.** `scripts/release-cut.sh` holds the rule that ADR 0060 §4 states: create or reuse the `release-cut/` ref, skip when a run is active on it, and dispatch only when `ci.yml` on the first parent concluded `success`. The push run calls it with the merge commit, and the schedule run calls it with none, so it finds the pending merge commit itself. `scripts/release-cut-test.sh` runs it against a fake `gh` as a step of `just test`.
3. **A schedule run has its own concurrency group.** Its group is `release-schedule`, not main's `release-refs/heads/main`, so a tick can never replace a queued push run. Ticks may replace each other, which loses nothing because each tick only reads the current state.
4. **The bound.** A merged release PR left pending waits at most one tick after `ci.yml` turns green on its first parent: 10 minutes, plus GitHub's delay in starting schedule runs.
5. **It never cuts twice and never cuts on a red or pending parent.** A tick dispatches nothing while `ci.yml` on the first parent is failed, cancelled, pending or missing, and nothing while a cut runs on the ref. The cut run still cuts only while the PR is labelled `autorelease: pending`. release-please relabels it `autorelease: tagged` when it creates the release, and cut runs on one ref share a concurrency group, so a second dispatched run waits and then cuts nothing.

## Consequences

- No release waits for a push run to survive main's concurrency group, and no release needs a hand dispatch.
- The schedule runs on `ubuntu-latest` with `GITHUB_TOKEN` alone: no paid or larger runner and no secret.
- A tick costs one short job every 10 minutes, and that job exits after a few API calls when nothing is pending.

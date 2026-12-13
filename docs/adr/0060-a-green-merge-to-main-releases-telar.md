# ADR 0060: A green merge to main releases telar

## Status

Accepted. 2026-12-06, outcome c-000385 (design f-013536, accepted by the lead in f-013556). Amends [ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) W39, "cutting a release is the User's call".

## Context

`release.yml` runs release-please on every push to main. release-please only opens or updates the release PR, and a person merges it. That merge's push cuts the tag, builds, attests, uploads and publishes npm in about 3 minutes. On 2026-12-06 guild outcomes that needed a telar fix waited for that hand merge, then for a hand pin bump in guild.

Both repos have no secrets. A merge made with `GITHUB_TOKEN` starts no new workflow run, and a build attestation names the commit of the run that made it. A `workflow_run` trigger is a dangerous trigger for zizmor, and a reusable call from `ci.yml` would put the release under `ci.yml`'s 10-minute job limit.

## Decision

1. **A push to main whose `ci.yml` run succeeds releases telar with no hand step.** The release-please job first waits for the `ci.yml` push run on `github.sha`. It goes on only when that run succeeded and the commit is still main's head. A failed CI run or a newer head ends the job with nothing released and a line in the step summary.
2. **The job merges the release PR itself and never creates a release.** On a push, release-please runs with `skip-github-release: true`, so it only opens or updates the release PR. The job takes the PR from release-please's output. When release-please reports none because the PR's body is unchanged, the job finds the open PR by its `autorelease: pending` label. It checks again that main's head is `github.sha` and merges the PR with `GITHUB_TOKEN` and `--match-head-commit`.
3. **The cut runs on the release merge commit and nowhere else.** A `GITHUB_TOKEN` merge starts no push run, but a `GITHUB_TOKEN` dispatch does. The job creates the branch `release-cut/<merge commit>` at the merge commit and dispatches `release.yml` on it, so the dispatched run's `github.sha` is the merge commit whatever lands on main meanwhile. That run cuts only when `github.sha` is the merge commit of a merged release PR still labelled `autorelease: pending`, the commit is on main, and `ci.yml` passed on its first parent. A second release-please step with `target-branch: main` and `skip-github-pull-request: true` then tags that commit and creates the release. The build attestations therefore name the tag commit, as the npm job and guild's pin check require. The job's `release_created` and `tag_name` come from that step alone, so the build, SDK, publish, npm and verify jobs run unchanged. A dispatch on main, or on any commit that is not a pending release merge, cuts nothing and stays a dry run.
4. **The next push run cuts a pending release.** Any push run that finds a merged release PR still labelled `autorelease: pending` (a hand merge, a merge that landed on a newer head, or a cut that failed) dispatches the cut on that PR's merge commit instead of updating the release PR. The job dispatches only when `ci.yml` passed on the merge commit's first parent and no run is active on `release-cut/<merge commit>`. If main moved to a commit whose `ci.yml` is still running just before the bot merge, that commit becomes the first parent, nothing is dispatched yet, and the push run for that commit dispatches the cut once its `ci.yml` passes. A person can retry a failed cut with `gh workflow run release.yml --ref release-cut/<merge commit>`. Creating a new `release-cut/` branch deletes the older ones.
5. **Installing stays by hand.** A release reaches a host only through `telar upgrade` ([ADR 0058](0058-telar-send-and-telar-upgrade-amend-the-verb-set.md) §2), which checks and replays every instance before the swap.

## Consequences

- The release-please job waits for `ci.yml`, so its `timeout-minutes` is 15, above `ci.yml`'s 10-minute job limit.
- The `sdk` job skips its `npm publish --dry-run` when npm already holds the version, as it does on every pull request after a release, and says so in the step summary.
- The release commit is not run through `ci.yml`. It differs from its green parent only in versions, the changelog and `Cargo.lock` versions, and the build job's `cargo build --locked` and `--version` check gate it.
- guild follows telar releases on its own schedule ([guild ADR 0092](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0092-guild-opens-a-pin-bump-pr-for-each-telar-release.md)).

## Amended

[ADR 0061](0061-a-scheduled-tick-reconciles-a-pending-release.md) amends §4. A schedule run every 10 minutes also dispatches the cut of a pending release once `ci.yml` passed on its first parent, in its own concurrency group, so a pending release no longer waits for the next push run. A run now deletes only the `release-cut/` refs of earlier release merges, so an overlapping run never deletes the ref another run dispatches on.

[ADR 0064](0064-one-reusable-release-workflow-merges-release-and-workflow-prs-with-github-token.md) amends §1 and §3. The release job lives in the reusable `release-pr.yml`, which `release.yml` calls. "`ci.yml` passed" now means a `ci.yml` run on main for that commit concluded `success`, started by a push or by `workflow_dispatch`.

[ADR 0082](0082-feat-fix-perf-revert-and-refactor-commits-release-telar.md) amends §1. It names the non-breaking commit types that release telar: `feat`, `fix`, `perf`, `revert` and `refactor`. A range with only non-breaking `chore`, `docs`, `style`, `test`, `build` or `ci` commits releases nothing. A breaking commit of any type releases with a major bump, under `bump-minor-pre-major` and the major guard of ADR 0064.

[ADR 0084](0084-release-prs-merge-when-their-ci-completes.md) amends the Context. A `workflow_run` trigger on `ci.yml`'s completion is safe here because the release jobs read only the GitHub API and check out nothing from the triggering run, so the release PR merges when its CI completes green.

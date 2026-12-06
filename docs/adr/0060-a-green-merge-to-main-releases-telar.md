# ADR 0060: A green merge to main releases telar

## Status

Accepted. 2026-12-06, outcome c-000385 (design f-013536, accepted by the lead in f-013556). Amends [ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) W39, "cutting a release is the User's call".

## Context

`release.yml` runs release-please on every push to main. release-please only opens or updates the release PR, and a person merges it. That merge's push cuts the tag, builds, attests, uploads and publishes npm in about 3 minutes. On 2026-12-06 guild outcomes that needed a telar fix waited for that hand merge, then for a hand pin bump in guild.

Both repos have no secrets. A merge made with `GITHUB_TOKEN` starts no new workflow run, and a build attestation names the commit of the run that made it. A `workflow_run` trigger is a dangerous trigger for zizmor, and a reusable call from `ci.yml` would put the release under `ci.yml`'s 10-minute job limit.

## Decision

1. **A push to main whose `ci.yml` run succeeds releases telar with no hand step.** The release-please job first waits for the `ci.yml` push run on `github.sha`. It goes on only when that run succeeded and the commit is still main's head. A failed CI run or a newer head ends the job with nothing released and a line in the step summary.
2. **The job merges the release PR itself and never creates a release.** On a push, release-please runs with `skip-github-release: true`, so it only opens or updates the release PR. The job then finds the open PR by its `autorelease: pending` label, because release-please reports no PR when the PR's body is unchanged. It checks again that main's head is `github.sha` and merges the PR with `GITHUB_TOKEN` and `--match-head-commit`.
3. **The cut runs on the release merge commit and nowhere else.** A `GITHUB_TOKEN` merge starts no push run, but a `GITHUB_TOKEN` dispatch does. The job creates the branch `release-cut/<merge commit>` at the merge commit and dispatches `release.yml` on it, so the dispatched run's `github.sha` is the merge commit whatever lands on main meanwhile. That run cuts only when `github.sha` is the merge commit of a merged release PR still labelled `autorelease: pending`, the commit is on main, and `ci.yml` passed on its first parent. A second release-please step with `target-branch: main` and `skip-github-pull-request: true` then tags that commit and creates the release. The build attestations therefore name the tag commit, as the npm job and guild's pin check require. The job's `release_created` and `tag_name` come from that step alone, so the build, SDK, publish, npm and verify jobs run unchanged. A dispatch on main, or on any commit that is not a pending release merge, cuts nothing and stays a dry run.
4. **The next push run cuts a pending release.** Any push run that finds a merged release PR still labelled `autorelease: pending` (a hand merge, or a cut that failed) dispatches the cut on that PR's merge commit instead of updating the release PR. The `release-cut/<merge commit>` branch marks the dispatch, so each merge commit is dispatched once; a person retries a failed cut with `gh workflow run release.yml --ref release-cut/<merge commit>`. Dispatching a new cut deletes the older `release-cut/` branches.
5. **Installing stays by hand.** A release reaches a host only through `telar upgrade` ([ADR 0058](0058-telar-send-and-telar-upgrade-amend-the-verb-set.md) §2), which checks and replays every instance before the swap.

## Consequences

- The release-please job waits for `ci.yml`, so its `timeout-minutes` is 15, above `ci.yml`'s 10-minute job limit.
- The release commit is not run through `ci.yml`. It differs from its green parent only in versions, the changelog and `Cargo.lock` versions, and the build job's `cargo build --locked` and `--version` check gate it.
- guild follows telar releases on its own schedule ([guild ADR 0092](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0092-guild-opens-a-pin-bump-pr-for-each-telar-release.md)).

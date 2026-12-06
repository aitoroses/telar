# ADR 0060: A green merge to main releases telar

## Status

Accepted. 2026-12-06, outcome c-000385 (design f-013536, accepted by the lead in f-013556). Amends [ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) W39, "cutting a release is the User's call".

## Context

`release.yml` runs release-please on every push to main. release-please only opens or updates the release PR, and a person merges it. That merge's push cuts the tag, builds, attests, uploads and publishes npm in about 3 minutes. On 2026-12-06 guild outcomes that needed a telar fix waited for that hand merge, then for a hand pin bump in guild.

Both repos have no secrets. A merge made with `GITHUB_TOKEN` starts no new workflow run, and a build attestation names the commit of the run that made it. A `workflow_run` trigger is a dangerous trigger for zizmor, and a reusable call from `ci.yml` would put the release under `ci.yml`'s 10-minute job limit.

## Decision

1. **A push to main whose `ci.yml` run succeeds releases telar with no hand step.** The release-please job first waits for the `ci.yml` push run on `github.sha`. It goes on only when that run succeeded and the commit is still main's head. A failed CI run or a newer head ends the job with nothing released and a line in the step summary.
2. **The job merges the release PR itself.** After release-please updates the release PR, the job checks again that main's head is `github.sha`, merges the PR with `GITHUB_TOKEN` and dispatches `release.yml` on main.
3. **The dispatched run cuts the release.** A `GITHUB_TOKEN` merge starts no push run, but a `GITHUB_TOKEN` dispatch does. On a dispatch with no `tag`, the job goes on only when `github.sha` is main's head and `ci.yml` passed on its first parent. A second release-please step with `skip-github-pull-request: true` then tags and creates the release for the merged release PR. The cut happens in a run whose `github.sha` is the tag commit, so the build attestations name the tag commit, as the npm job and guild's pin check require. The job's `release_created` and `tag_name` come from that step, so the build, SDK, publish, npm and verify jobs run unchanged. A dispatch with nothing to cut stays a dry run.
4. **A hand merge of the release PR still works.** Its push runs the same job, and the first release-please step reports the release.
5. **Installing stays by hand.** A release reaches a host only through `telar upgrade` ([ADR 0058](0058-telar-send-and-telar-upgrade-amend-the-verb-set.md) §2), which checks and replays every instance before the swap.

## Consequences

- The release-please job waits for `ci.yml`, so its `timeout-minutes` is 15, above `ci.yml`'s 10-minute job limit.
- The release commit is not run through `ci.yml`. It differs from its green parent only in versions, the changelog and `Cargo.lock` versions, and the build job's `cargo build --locked` and `--version` check gate it.
- guild follows telar releases on its own schedule ([guild ADR 0092](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0092-guild-opens-a-pin-bump-pr-for-each-telar-release.md)).

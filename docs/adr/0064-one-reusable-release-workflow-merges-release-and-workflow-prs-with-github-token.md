# ADR 0064: One reusable release workflow merges release and workflow PRs with GITHUB_TOKEN

## Status

Accepted. 2026-12-07, outcome c-000497 (design f-018552, accepted by the lead with binding additions in f-018572, on the User's decision f-018443). Amends [ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §1 and §3, [ADR 0061](0061-a-scheduled-tick-reconciles-a-pending-release.md) §2 and [ADR 0063](0063-release-pr-mode-runs-on-one-serialized-path.md) §5.

## Context

PRs that workflows open got no CI and did not merge by themselves. telar#402 (2026-12-06), telar-guild#104 (release 0.24.0) and telar-guild#106 (pin telar 0.23.1) had no checks until a person closed and reopened them. guild's `release.yml` ran its own release-please job with no merge at all, while telar's merged and cut its release PR (ADR 0060). The two release workflows had drifted apart.

The User decided on 2026-12-07: no GitHub App and no personal token. `GITHUB_TOKEN` is the only credential. A PR opened with `GITHUB_TOKEN` starts no `pull_request` run, but a `GITHUB_TOKEN` `workflow_dispatch` does, so the opening workflow dispatches `ci.yml` on the PR branch. A scheduled run merges the PR on a green run of its exact head. Release PRs need no CI of their own: one merges only when `ci.yml` passed on main's unchanged head. Repo settings stay as they are: no branch protection and native auto-merge off.

## Decision

1. **One reusable release workflow.** `.github/workflows/release-pr.yml` (`on: workflow_call`, outputs `release_created` and `tag_name`) holds the release job of ADR 0060 to 0063: the gate, the pending lookup, release-please in PR mode, the release PR merge, the cut dispatch, the head check and the cut. Each repo's `release.yml` calls it as its job `release` and keeps its own build, publish and verify jobs. telar calls `./.github/workflows/release-pr.yml`. guild calls `aitoroses/telar/.github/workflows/release-pr.yml@<commit of the pinned telar tag>`, and its pin bump moves that commit with the pin. The caller holds the triggers (push to main, a `*/10` schedule, `workflow_dispatch`) and the concurrency group `release-${{ github.ref }}`. The reusable workflow has no group of its own, because a callee in its caller's group waits on itself.
2. **The cut rule lives in the workflow.** A reusable workflow checks out its caller, not telar, so a script file in telar is not reachable from guild. `scripts/release-cut.sh` is gone, and its body is the run script of the step `dispatch`. `scripts/release-cut-test.sh` extracts that script with `yq` and runs it against the fake `gh`, so the test still drives the one definition. This replaces ADR 0061 §2's script file.
3. **"ci.yml passed on a commit" means a `ci.yml` run on main.** The gate, the cut rule and the head check read the newest `ci.yml` run on the commit with head branch `main` and conclusion `success`, whether a push or a `workflow_dispatch` started it. A `GITHUB_TOKEN` merge starts no push run, so the dispatched run is the only CI such a commit gets. This replaces "the `ci.yml` push run" in ADR 0060 §1 and §3.
4. **Workflow-opened code PRs.** A workflow that opens a PR pushes its head to a branch under `auto/` and runs `gh workflow run ci.yml --ref <branch>`. On push and schedule runs, `release-pr.yml` merges every open `auto/` PR on main opened by `app/github-actions` whose exact head has a `workflow_dispatch` `ci.yml` run that concluded `success`, with `gh pr merge --merge --match-head-commit <head>`. After a merge it runs `gh workflow run ci.yml --ref main`, so main's new head gets the CI that the gate and the cut rule read. A PR that is not green yet, or that fails to merge, waits for the next run with a line in the step summary.
5. **`scripts/ci-lint.sh` holds the rule in both repos.** telar runs it in `just hygiene`. guild's `just lint` runs the pinned telar checkout's copy on guild's workflows. Each error names `release-pr.yml`. Besides ADR 0063 §5, it refuses:
   - a `googleapis/release-please-action` step in any file but `release-pr.yml`;
   - a caller of `release-pr.yml` whose concurrency group is not exactly `release-${{ github.ref }}`. A reusable workflow's PR-mode step is checked for its `if` and inputs, and its callers for the group, which replaces ADR 0063 §5's group check on the step's own file;
   - a step that uses `create-github-app-token`, any `secrets.*` reference other than `secrets.GITHUB_TOKEN`, and a job with `secrets:`. npm publishes through OIDC (`id-token: write`) and needs no secret;
   - a run script with `gh pr create` that does not name a branch under `auto/` and run `gh workflow run ci.yml`.
   - a workflow that opens a PR when no workflow calls `release-pr.yml`, and a local `release-pr.yml` without exactly one step `Merge green workflow-opened PRs` that merges `auto/` PRs and dispatches `ci.yml` on main. That step's `if` must be exactly `github.event_name == 'push' || github.event_name == 'schedule'` and its job has no `if`, so a guard that disables it, such as `${{ false }}`, fails the lint, as ADR 0063 §5 pins the PR-mode condition;
   - a `ci.yml` without `workflow_dispatch` in a repo that calls `release-pr.yml` or opens a PR. telar's `ci.yml` gains that trigger, and a dispatched run checks everything, as a push does.

   A job that calls a reusable workflow cannot set `timeout-minutes`, so the timeout rule skips it. `scripts/ci-lint-test.sh` runs the lint on mutants of each rule, and each must fail.

## Consequences

- A pin PR and a release PR in either repo reach a tag with no human step: the pin PR merges on its green dispatched run, the release PR on main's green head, and the cut runs on the release merge commit.
- guild's release follows telar's: a change to the release job is a telar release, and guild takes it with the pin.
- A PR a person opens keeps its normal `pull_request` CI and is never merged by the workflow.

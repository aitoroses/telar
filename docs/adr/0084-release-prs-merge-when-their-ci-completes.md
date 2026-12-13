# ADR 0084: Release PRs merge when their CI completes

## Status

Accepted. 2026-12-13, outcome c-000642 for telar#544 (design f-025272, accepted by the lead in f-025291). Amends [ADR 0060](0060-a-green-merge-to-main-releases-telar.md) Context, [ADR 0063](0063-release-pr-mode-runs-on-one-serialized-path.md) §2 and §5, and [ADR 0064](0064-one-reusable-release-workflow-merges-release-and-workflow-prs-with-github-token.md) §4 and §5.

## Context

Only push runs and the 10-minute ticks merged the release PR. They share one concurrency group with a single pending slot, so on a busy day a run that could merge kept being replaced. On 2026-12-13 release 6.40.1 waited about two hours because each merge to main reset the release PR, and only a tick could merge it after its dispatched `ci.yml` went green.

The merge step also exited 0 on every path that did not merge, a red head included, so the run reported success when nothing merged.

ADR 0060 turned down `workflow_run` because zizmor calls it a dangerous trigger. The danger is a run that checks out or downloads code from the triggering run and runs it with a write token. The release jobs do neither: they read the GitHub API and check out main, as a tick does.

## Decision

1. **`ci.yml`'s completion starts a release run.** `release.yml` gains `on.workflow_run` with `workflows: [ci]`, `types: [completed]` and `branches: [main, release-please--branches--main--components--telar]`. Whichever of main's head CI and the release PR head CI completes last starts the run that merges. The run's ref is `refs/heads/main`, so it joins `release-${{ github.ref }}` with push, tick and cut runs (ADR 0063 §1). The trigger line carries `# zizmor: ignore[dangerous-triggers]` with this reason.
2. **Only this repository's runs count.** `check-guild` and the `release-pr.yml` caller run on `workflow_run` only when `github.event.workflow_run.head_repository.full_name == github.repository`, so a fork's CI, even on a branch named `main`, starts nothing. No job checks out or downloads anything from the triggering run, and no permission is added.
3. **A `workflow_run` run is a tick.** Every place `release-pr.yml` tests `github.event_name == 'schedule'` also accepts `workflow_run`, so the run follows the tick procedure (ADR 0063 §2 and §3): the gate looks once with no wait, the pending lookup and PR mode run, and `Merge green workflow-opened PRs` and `rerun` run. A run that replaces a queued push run in the group's one pending slot loses nothing. `build` and `sdk` skip a `workflow_run` run as they skip a tick. The push gate's wait, and the dispatch, head and cut steps, are unchanged. The 10-minute tick and the push path stay as the fallback.
4. **The merge gates are unchanged.** The release PR merges only when its exact head's newest dispatched `ci.yml` run concluded `success`, `check-guild` and `pr-title` pass, the major hold allows it, main's head is green and still main, and `gh pr merge --match-head-commit` holds. A head that moved after the completed run merges nothing, and the new head's own CI completion retries.

   On a `workflow_run` run, `steps.merge` runs even when the gate found main's head not green yet. It reads the release PR head and its newest dispatched run as usual. Main's green head stays a precondition: the step waits just before the title check and the merge, so it posts no status and merges nothing. It can still refuse a red head, so that head's own completion run reports it even while main's CI runs.
5. **No silent skip.** `steps.merge` writes `outcome` and `reason` on every path, and the reason is also its step summary line:
   - `merged`: it merged the release PR, or a merged release PR waits for its cut.
   - `waiting`: no release PR is open, main moved or its head is not green yet, no dispatched run exists yet (it dispatches one), the run is in progress, `check-guild` is pending or missing, the head moved, or a major waits for its compatibility check.
   - `refused`: the newest dispatched run on the head concluded other than `success`, `check-guild` failed, the title is not a Conventional Commit, or the manifests could not be read.

   `steps.merge` also writes the `head` it checked. The last step, `Report the release PR merge`, runs when `steps.merge` ran. It emits `::notice::` for `merged` and `waiting`. For `refused` it emits `::error::` and fails the job on the `workflow_run` run that this head's own CI completion started (`github.event.workflow_run.head_sha` equals `head`), so a red head turns one run red. Push, tick and other `workflow_run` runs emit `::warning::` and stay green, so a red release PR does not fail every 10 minutes. A missing outcome fails the job.
6. **`just hygiene` holds the shape.** `scripts/ci-lint.sh` accepts `on.workflow_run` only in a workflow that calls `release-pr.yml`, with exactly `workflows: [ci]` and `types: [completed]`, the head-repository guard in the `if` of every job without `needs` and of the caller, and no checkout or artifact download from the triggering run. The pinned `if` strings of ADR 0063 §5 and ADR 0064 §5 gain the `workflow_run` alternative:
   - the PR-mode step: `${{ !steps.pending.outputs.commit && (steps.gate.outputs.go == 'true' || github.event_name == 'schedule' || github.event_name == 'workflow_run') }}`;
   - `Merge green workflow-opened PRs`: `github.event_name == 'push' || github.event_name == 'schedule' || github.event_name == 'workflow_run'`.

   `scripts/ci-lint-test.sh` refuses mutants with `workflow_run` on another workflow, after another workflow or event type, without either guard, checking out or downloading from the triggering run, and with the old pinned strings. guild, which calls `release-pr.yml` without `workflow_run`, still passes. `scripts/release-cut-test.sh` runs `steps.merge` and the report step against its fake `gh`: a green current head merges with outcome `merged`, a stale head waits, and a red head is `refused`, failing the report on its own `workflow_run` run and warning on main's run and on a tick. A section drives the gate, `steps.merge` and the report step on a `workflow_run` run, applying each step's own `if`. A red or cancelled head refuses and fails its own run while main's CI is still running. A green head waits until main's completion merges it, and a red main merges nothing.

## Consequences

- A green release PR merges within one CI completion, not at the next free tick.
- A red release PR fails one release run, the one its CI completion started, and warns on the others.
- GitHub limits `workflow_run` chains and starts no run for some `GITHUB_TOKEN` events. The release PR's CI is a `GITHUB_TOKEN` dispatch, so only a live run on main can prove that its completion starts a release run. If GitHub never starts one, the ticks still merge the release PR.
- guild can take the trigger after its pin moves. Its own `release.yml` decides that.

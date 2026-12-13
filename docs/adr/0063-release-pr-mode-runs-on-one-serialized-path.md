# ADR 0063: Release PR mode runs on one serialized path

## Status

Accepted. 2026-12-07, outcome c-000496 (design f-017833, accepted by the lead in f-017851). Amends [ADR 0061](0061-a-scheduled-tick-reconciles-a-pending-release.md) §4 and [ADR 0062](0062-a-scheduled-tick-opens-the-next-release-pr.md) §3.

## Context

On 2026-12-07 telar#425 "chore(main): release 0.1.0" appeared two minutes after v0.23.1. Tick 47805213750 ran in the `release-schedule` group, and push run 47804619616 ran in `release-refs/heads/main`. The push run merged release PR #424 (0.23.1) at about 10:57:30. The tick had looked for a pending release at 10:57:20, before the merge, and found none. Its release-please step then read main's manifest, already 0.23.1, while tag v0.23.1 did not exist yet, because the cut ran from 10:57 to 11:00. release-please logged "Expected 1 releases, only found 0", fell back to the initial version 0.1.0 and wrote it onto the release branch as #425.

The branch was not the fault. Every release PR from #395 to #424 used `release-please--branches--main--components--telar`, as #425 did. The fault is two concurrency groups, so PR mode can run between a release merge and its tag. A tag-exists guard read before release-please still races a merge that lands between the guard and release-please's own manifest read.

## Decision

1. **Push and tick share one concurrency group.** `release.yml`'s group is `release-${{ github.ref }}`. A push to main and a tick both have ref `refs/heads/main`, so every run that can run release-please in PR mode or merge a release PR runs alone. Cut dispatches keep their own `release-cut/<merge commit>` refs and groups. This replaces ADR 0061 §4.
2. **Push and tick run one procedure.** A tick runs the same steps as a push run, so a tick that replaces a queued push run, or the reverse, loses nothing beyond one tick. The step `Reconcile a pending release` is gone: the merge step cuts a pending release on both events.
3. **A tick gates once and may merge.** On a tick, the gate looks once, with no wait and no error. It lets the run merge only when `ci.yml`'s push run on main's head concluded `success` and that commit is still main's head ([ADR 0060](0060-a-green-merge-to-main-releases-telar.md) §2). A release merge commit has no `ci.yml` run, so a tick on it never merges. This replaces ADR 0062 §3, "a tick never merges".
4. **release-please never runs in PR mode while a merged release is untagged.** Its step still runs only when no merged release PR is labelled `autorelease: pending`. Serialization makes that lookup and release-please's manifest read see the same main.
5. **`just hygiene` holds the shape.** `scripts/ci-lint.sh` allows the one shape that closes the race, not only a fix of today's spelling. It refuses:
   - more than one `googleapis/release-please-action` step without `skip-github-pull-request: true` across all workflows;
   - a workflow with that step whose concurrency group is not exactly `release-${{ github.ref }}`, so a group keyed by event or by run fails;
   - that step's `if` unless it is exactly `${{ !steps.pending.outputs.commit && (steps.gate.outputs.go == 'true' || github.event_name == 'schedule') }}`, so a tick cannot bypass the pending check. The lint compares the whole string and parses nothing, so changing the condition needs a matching change to the lint, which review sees;
   - that step setting `target-branch`, `config-file`, `manifest-file` or `release-as`;
   - a `release-please-config.json` without exactly one package `.` named `telar`, or with `component`, `release-as`, `separate-pull-requests` or `group-pull-request-title-pattern` at the top level or in the package.

   `scripts/ci-lint-test.sh`, a step of `just test`, runs the lint on main's workflows and on mutants: a group keyed by event, a group keyed by run, a pending check behind `|| github.event_name == 'schedule'`, no pending check, and the pending check's text only inside a string literal. Each mutant must fail.

## Consequences

- There is one release PR on one branch, and it never carries a version below the manifest.
- A tick that finds main's head green merges the open release PR without waiting for another push.
- A manual `workflow_dispatch` from main, such as an npm re-publish by tag, shares the group, so a queued tick can replace it while another run holds the group. Run it again when that happens.
- telar#425 is closed and its `autorelease: pending` label removed. Its branch stays, because release-please reuses it.

## Amended

[ADR 0064](0064-one-reusable-release-workflow-merges-release-and-workflow-prs-with-github-token.md) amends §5. The PR-mode step lives in the reusable `release-pr.yml`, which has no concurrency group of its own. The lint checks its `if` and inputs there and checks the group on every workflow that calls it. The lint also refuses release-please outside `release-pr.yml`, any credential but `GITHUB_TOKEN`, and a workflow-opened PR with no branch under `auto/` or no `ci.yml` dispatch.

[ADR 0084](0084-release-prs-merge-when-their-ci-completes.md) amends §2 and §5. A run started by `ci.yml`'s completion is a tick and joins the same group, and the pinned PR-mode `if` gains `|| github.event_name == 'workflow_run'`.

# ADR 0069: Gates fail to a named seat and prove on real work before blocking

## Status

Accepted. 2026-12-09, outcome c-001095 (design f-039811, accepted by the lead in f-039840). Amends [ADR 0052](0052-ci-workflows-hold-a-fast-shape.md) and [ADR 0065](0065-a-check-with-nothing-to-observe-leaves-its-case-stuck.md).

## Context

Five separate gate incidents showed the same structural failure: a gate that could not observe or timed out left cases silently waiting with no named seat notified, or a newly enabled gate blocked merges and releases before proving itself on real work:

1. A required ruleset check (`check-guild`) blocked a release tick because `workflow_dispatch` runs did not publish the required check context.
2. A workflow `startup_failure` in `pr-title.yml` left merge checks pending until caught manually.
3. `check-guild` hit its 10-minute job timeout and was cancelled before reporting a red diagnostic or commit status. Later evidence confirmed the same family across `#508` (run `48409434614`, cancelled at the 10-minute ceiling, then red on guild v0.42.1's slow-test reporter under load alongside `#505` and `#509`) and `#511` (run `48415181629`, where a close/reopen after `c-001071` merged executed on a stale PR merge ref without the inner step deadline and was cancelled at the ceiling).
4. `result.prod-size` hit an anonymous GitHub 403 rate limit because `gh` resolution under launchd ran a mise shim and `OnceLock<Option<String>>` cached `None` forever, while observer errors were tracked separately from unobservable checks and never marked cases stuck or notified a seat.
5. A `show/2` wake timeout left a seat unable to progress without immediate diagnostic handoff.

Point fixes to individual gates leave the same failure class open for every future check, CI job, and wake gate.

## Decision

1. **Three-state gate contract.** Every gate is in exactly one of three states:
   - **Pending ("not yet")**: `ok: null` with no fault. The case waits cleanly (`stuck: false`).
   - **Decided**: `ok: true | false`, recorded on the trail as `check-observed`.
   - **Broken (`GateFault`)**: either `unobservable` or an observer/command error (including timeouts and missing auth). A broken gate never sits silently as "not yet".

2. **Unified gate faults and one-pass handoff.** `CHECK_UNOBSERVABLE` (`check-unobservable.json`) and `CHECK_ERRORS` (`check-errors.json`) unify into one `GateFaultMap` (`GateFault::Unobservable | GateFault::Error`). Broken-gate detection evaluates required checks per non-optional step and active wait rather than general case liveness: a step whose required checks include a faulted check hands off as gate broken even if a sibling check on the same step is pending, and `optional: true` steps never hide a broken required gate (while idle optional-only cases with no faulted checks remain un-stranded and non-optional unspent steps preserve [ADR 0065](0065-a-check-with-nothing-to-observe-leaves-its-case-stuck.md) §5). During the same host pass, after observing checks and binding seats, the host enqueues a deduplicated `PendingStuckNotice` with `StuckReason::GateBroken { check, detail }` and episode `gate:<case>:<check>:<fault-hash>` for each newly gate-broken open case, delivers it as a `stuck-notice` message via `stuck_candidate_roles` (`seating.on_stuck_role` -> active/configured manual -> active -> declared roles), and wakes the recipient seat in the same pass. Persisted notices and host logs carry only explicitly safe fault categories or codes (`unobservable` or the validated error code), never raw observer or command output. The stored gate notice clears automatically when the check observes cleanly or the case moves. No `check-observed` fact or spec migration is written for a broken gate.

3. **Distinct "not yet" vs "gate broken" views.** Host views (`StuckDetail::Host`) format `gate broken (<check> <args>): <reason>`; seat-scoped views (`StuckDetail::Scoped`) format `gate broken (<check>): <reason-or-code>` without cross-scope args. `telar show`, `telar status`, `telar case`, and `telar cases` render `[gate broken]` distinctly from `waiting` (`telar.cases/1` exposes boolean `rows[].gateBroken` while keeping `rows[].waitingOn` strictly role names) so seats never confuse "not yet" with a broken gate.

4. **Shadow-before-blocking rollout.** No new merge, release, or protocol gate may block merges, releases, or wakes until it has run observe-only (shadow mode) and passed on real pull requests and `workflow_dispatch` release pull requests.

5. **Bounded-red CI timeouts and stale merge refs.** Amending [ADR 0052](0052-ci-workflows-hold-a-fast-shape.md), every per-PR compatibility or integration CI job enforces an inner step `timeout-minutes` strictly below its job `timeout-minutes` (checked by `scripts/ci-lint.sh`, requiring a timed execution step even when no inner step matches a name selector), so a slow check finishes red with a diagnostic and allows follow-up status steps to run rather than being cancelled at the job ceiling. To distinguish a **stale PR merge ref** (like `#511` run `48415181629`) from a **broken gate**: a broken gate marks the case `stuck` (`[gate broken]`) with a `stuck-notice` because the observer errored or could not observe, whereas a stale merge ref records a normal failed check (`check-observed` `ok: false`, not `[gate broken]`) whose workflow run checked out an older `refs/pull/<n>/merge` predating the merged workflow fix on `main`. Inspect the run's merge commit against `main`: if it predates the workflow fix, rebasing or pushing to the PR branch regenerates the merge ref; if the run already includes the current workflow and still cancels or the observer faults, treat it as a broken gate.

6. **PATH-independent host GitHub authentication.** For `GITHUB_PIECES` calling `https://api.github.com`, after `GH_TOKEN` and `GITHUB_TOKEN`, the host probes absolute system `gh` paths (`/opt/homebrew/bin/gh`, `/usr/local/bin/gh`, `/usr/bin/gh`) before absolute non-shim `PATH` entries (skipping relative, empty, or `shims` directories), invokes `gh auth token --hostname github.com` with working directory `/`, and caches only non-empty tokens in `Mutex<Option<String>>` so transient failures recover on the next pass. Anonymous HTTP `403` responses classify alongside `401` and `404` as `GITHUB_AUTH_MISSING`. No token value or credential file path is ever written to code, configuration, logs, or trail.

7. **Architect-grouped gate changes.** Changes affecting gates that can block cases, merges, or releases are designed together under this contract rather than patched case by case.

## Consequences

- Any check that errors or cannot observe marks every affected open case stuck and delivers a deduplicated `stuck-notice` to a named seat within one host pass.
- Pending checks continue to wait quietly without false alarms.
- Launchd hosts authenticate GitHub API reads without a hand-set `GH_TOKEN` wrapper or PATH dependence.
- Companion installation skills (such as guild's guidance on waiting vs gate broken and `on_stuck_role` wiring) remain in their own installation repository.

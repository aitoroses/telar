# ADR 0069: Gates fail to a named seat and prove on real work before blocking

## Status

Accepted. 2026-12-09, outcome c-001095 (design f-039811, accepted by the lead in f-039840). Amends [ADR 0052](0052-ci-workflows-hold-a-fast-shape.md) and [ADR 0065](0065-a-check-with-nothing-to-observe-leaves-its-case-stuck.md).

## Context

Five separate gate incidents showed the same structural failure: a gate that could not observe or timed out left cases silently waiting with no named seat notified, or a newly enabled gate blocked merges and releases before proving itself on real work:

1. A required ruleset check (`check-guild`) blocked a release tick because `workflow_dispatch` runs did not publish the required check context.
2. A workflow `startup_failure` in `pr-title.yml` left merge checks pending until caught manually.
3. `check-guild` hit its 10-minute job timeout and was cancelled before reporting a red diagnostic or commit status.
4. `result.prod-size` hit an anonymous GitHub 403 rate limit because `gh` resolution under launchd ran a mise shim and `OnceLock<Option<String>>` cached `None` forever, while observer errors were tracked separately from unobservable checks and never marked cases stuck or notified a seat.
5. A `show/2` wake timeout left a seat unable to progress without immediate diagnostic handoff.

Point fixes to individual gates leave the same failure class open for every future check, CI job, and wake gate.

## Decision

1. **Three-state gate contract.** Every gate is in exactly one of three states:
   - **Pending ("not yet")**: `ok: null` with no fault. The case waits cleanly (`stuck: false`).
   - **Decided**: `ok: true | false`, recorded on the trail as `check-observed`.
   - **Broken (`GateFault`)**: either `unobservable` or an observer/command error (including timeouts and missing auth). A broken gate never sits silently as "not yet".

2. **Unified gate faults and one-pass handoff.** `CHECK_UNOBSERVABLE` (`check-unobservable.json`) and `CHECK_ERRORS` (`check-errors.json`) unify into one `GateFaultMap` (`GateFault::Unobservable | GateFault::Error`). `stranded_cases` treats errored checks identically to unobservable checks. During the same host pass, after observing checks and binding seats, the host enqueues a deduplicated `PendingStuckNotice` with `StuckReason::GateBroken { check, detail }` and episode `gate:<case>:<check>:<fault-hash>` for each newly gate-broken open case, delivers it as a `stuck-notice` message via `stuck_candidate_roles` (`seating.on_stuck_role` -> active/configured manual -> active -> declared roles), and wakes the recipient seat in the same pass. The stored gate notice clears automatically when the check observes cleanly or the case moves. No new trail fact type or spec migration is added.

3. **Distinct "not yet" vs "gate broken" views.** Host views (`StuckDetail::Host`) format `gate broken (<check> <args>): <reason>`; seat-scoped views (`StuckDetail::Scoped`) format `gate broken (<check>): <reason-or-code>` without cross-scope args. `telar show`, `telar status`, `telar case`, and `telar cases --stuck` render `[gate broken]` distinctly from `waiting` so seats never confuse "not yet" with a broken gate.

4. **Shadow-before-blocking rollout.** No new merge, release, or protocol gate may block merges, releases, or wakes until it has run observe-only (shadow mode) and passed on real pull requests and `workflow_dispatch` release pull requests.

5. **Bounded-red CI timeouts.** Amending [ADR 0052](0052-ci-workflows-hold-a-fast-shape.md), every per-PR compatibility or integration CI job enforces an inner step `timeout-minutes` strictly below its job `timeout-minutes` (checked by `scripts/ci-lint.sh`), so a slow check finishes red with a diagnostic and allows follow-up status steps to run rather than being cancelled at the job ceiling.

6. **PATH-independent host GitHub authentication.** For `GITHUB_PIECES` calling `https://api.github.com`, after `GH_TOKEN` and `GITHUB_TOKEN`, the host probes absolute system `gh` paths (`/opt/homebrew/bin/gh`, `/usr/local/bin/gh`, `/usr/bin/gh`) before non-shim `PATH` entries (skipping any directory with a `shims` path component), invokes `gh auth token --hostname github.com` with working directory `/`, and caches only non-empty tokens in `Mutex<Option<String>>` so transient failures recover on the next pass. Anonymous HTTP `403` responses classify alongside `401` and `404` as `GITHUB_AUTH_MISSING`. No token value or credential file path is ever written to code, configuration, logs, or trail.

7. **Architect-grouped gate changes.** Changes affecting gates that can block cases, merges, or releases are designed together under this contract rather than patched case by case.

## Consequences

- Any check that errors or cannot observe marks every affected open case stuck and delivers a deduplicated `stuck-notice` to a named seat within one host pass.
- Pending checks continue to wait quietly without false alarms.
- Launchd hosts authenticate GitHub API reads without a hand-set `GH_TOKEN` wrapper or PATH dependence.
- Companion installation skills (such as guild's guidance on waiting vs gate broken and `on_stuck_role` wiring) remain in their own installation repository.

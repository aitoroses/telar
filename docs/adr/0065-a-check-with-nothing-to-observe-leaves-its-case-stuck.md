# ADR 0065: A check with nothing to observe leaves its case stuck

## Status

Accepted. 2026-12-07, outcome c-000513 (design f-018527, accepted by the lead in f-018544). Amends §2 and §4 of [ADR 0064](0064-telar-status-prints-text-by-default.md).

## Context

Case c-000502 waited in `merge-requested` on `github.merged` for a head already on main with no pull request. std's `github-pull` observer answered `ok: null` for that head, the same answer it gives for an open pull request, so the host kept the check pending and `stranded_cases` counted it as a way for the case to move. Nothing reported the case, and nothing could move it.

## Decision

1. **An observer can say a check has nothing to observe.** Beside `ok: null`, an answer may carry `unobservable: "<why>"`, a non-empty string. The host refuses it beside `ok: true | false` or `evidence` with `INVALID_OBSERVER_RESPONSE`. std's `github-pull/1` answers it when no pull request has the head; an open pull request stays a plain `ok: null`. Other std observers do not answer it yet.
2. **Unobservable is a report, not a fact.** The host writes nothing to the trail for it and moves no case. Each pass rewrites `check-unobservable.json` in the home with `{ why, since }` per awaited check it answered unobservable, keeping `since` while the answer holds. Open cases keep their pinned spec ([ADR 0008](0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)): the observer code comes from the loaded installation, so they are reached without a spec move.
3. **One stuck rule.** `stranded_cases` takes which awaited checks are unobservable: such a check is no way to move. `telar explore` passes none, so its results do not change. `telar status` and `telar check` pass the home's `check-unobservable.json`.
4. **Reports.** `telar status` names its case section `stuck cases`; each case carries its why, `waits on <check> <args>: <why>` or `deadlock`. `telar status --json` adds `unobservable: { why, since }` to the check in `awaitedChecks`. `telar check` prints `STUCK <case> waits on <check> <args>: <why>` after `CHECKED` for each stuck case with an unobservable check, and its exit code does not change.
5. **A spent step is no way to move.** Amended by outcome c-000544 (design f-019823). A step that goes from a state back to it and only opens children leaves the case where it was. Once it has run, it counts as spent until the case takes any other step. A step whose next run would reach its bound for the first time is not spent: that run records the limit and owes the bound's owner a decision. The set of spent steps is a fold of the trail, so it covers cases open on older specs and replay rebuilds it. `stranded_cases` drops a shown debt when every variant maps to a spent step; `telar explore` still counts every shown debt. `telar status` and `telar check` add `step <step> by <role> already ran from <state> and left the case there` to the case's why. Seats still see and can pay the debt.

## Consequences

- A head pushed moments before its pull request opens shows as stuck for one pass at most.
- A case already open is reported once the installation is rebuilt with this telar's std observers and the instance updated to it.

## Amended

[ADR 0070](0070-gates-fail-to-a-named-seat-and-prove-on-real-work-before-blocking.md) unifies `check-unobservable.json` and `check-errors.json` into one `GateFaultMap` so errored checks mark cases stuck identically to unobservable checks, delivers a deduplicated `stuck-notice` within the same host pass, and renders `gate broken (<check> ...): <reason>` with `[gate broken]` across host and seat views.

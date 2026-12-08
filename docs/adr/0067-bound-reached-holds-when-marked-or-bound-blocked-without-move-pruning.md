# ADR 0067: A bound-reached need holds when marked reached or bound-blocked, with no marker pruning on moves

## Status

Accepted. 2026-12-08, outcome c-000828. Amends [ADR 0041](0041-a-reached-bound-records-a-fact-on-first-hit-and-opens-its-linked-step.md).

## Context

Under [ADR 0041](0041-a-reached-bound-records-a-fact-on-first-hit-and-opens-its-linked-step.md), a `bound-reached` need on a `BoundRule::Linked` case held only once `reached_bounds` contained the bound key after a failing extra hit recorded `bound-limit-reached`. When a case reached `count >= max` without that extra hit, or moved to a spec whose effective limit placed an existing count at or above `max`, the bounded step was already blocked while its linked remedy step stayed hidden and refused.

Separately, pruning `reached_bounds` inside `apply_move` when a spec move raised a bound limit broke replay of historical 3.3.0 trails whose later `bound-limit-reached` facts depended on the unpruned marker set: one-bound trails with a raised limit, two-bound trails whose second hit opened a conjunctive remedy (`Reopen AND Retry`), and disjunctive `any(Reopen, Retry)` remedy trails whose second hit fell back to `Hold`/`Abort`.

Finally, `apply_bound_limit` checked `count != limit.get()`, which rejected a valid `FirstHit` `bound-limit-reached` fact when a spec move lowered a bound's effective limit below an existing `bound_counts` value (`count > limit`).

## Decision

1. **Runtime `bound-reached` evaluation (`bound_reached_met` in `needs.rs`).** During answer-driven evaluation (debt listing, admission, live/replayed answer steps, and brief conditions), `bound_reached_met(proto, rec, step, inputs)` holds when `bound_reached_marked(proto, rec, step) || step_bound_blocked(rec, s)` holds: either the step's bound key is recorded in `reached_bounds`, or the bound currently blocks the step (`locked_bounds` contains the key or `bound_counts >= effective_bounds`). Reaching `count >= max` or locking a bound opens its linked answer remedy directly without requiring a failing extra hit. Automatic, answer-free step selection (`step_needs_hold` / `select_step`) and any `any` node containing an `answer` branch matching the seat's submitted answer keep the 3.3.0 rule (`bound_reached_marked` under `BoundRule::Linked`, `count >= effective_bounds` under `BoundRule::PreT8a`) and ordinary `any` short-circuit evaluation, so trails written by 3.3.0 (including `any(boundReached(...), answer(...))` and `any` authorization short-circuits) replay identically without gaining an unrecorded step or changing branch selection, while `any` nodes holding only non-matching answers preserve the bound-blocked fallback for outer remedy answers.
2. **Marker-only `bound-limit-reached` classification (`bound_opens_owner_step` in `queries.rs`, `links_at_limit` in `steps.rs`).** `need_reachable_for_debt` checks `bound_reached_marked` (recorded `reached_bounds` markers only) rather than `bound_reached_met`. Because `apply_bound_limit` runs when `count >= limit`, comparing marker-only reachability before and after adding the hit bound preserves exact 3.3.0 classification for linked hits, unlinked hits, two-bound conjunctive trails, and `any`-branch remedy trails.
3. **No marker pruning on spec moves (`apply_move` in `moves.rs`).** Spec moves never prune `reached_bounds`, and no replay-only overrides are added. Every recorded trail keeps its exact recorded-fact meaning and debts across spec versions.
4. **Limit-lowered `FirstHit` admission (`apply_bound_limit` in `steps.rs`).** `apply_bound_limit` rejects a `bound-limit-reached` fact when `count < limit.get()` instead of `count != limit.get()`, admitting and replaying valid first hits when a spec move lowers a bound below an existing step count while continuing to reject any hit below the effective limit.

## Consequences

- Cases whose step is already blocked at or past its effective bound (including after a spec move) immediately offer and accept their linked remedy step without an extra failing hit.
- Attempting an exhausted bounded step on first hit still commits `bound-limit-reached` (not on `--dry-run`), drops the exhausted bounded step from debts, and opens `Hold`/`Abort` when no linked step opens.
- Every 3.3.0 trail, including one-bound, two-bound, and `any(Reopen, Retry)` trails across spec moves, replays identically without replay-only overrides.

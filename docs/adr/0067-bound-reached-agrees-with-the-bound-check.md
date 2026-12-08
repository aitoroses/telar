# ADR 0067: A reached bound agrees with the bound check across spec-version moves

## Status

Accepted. 2026-12-08, outcome c-000771 (design f-028065, accepted by the lead in f-028133). Amends §3 and §4 of [ADR 0041](0041-a-reached-bound-records-a-fact-on-first-hit-and-opens-its-linked-step.md).

## Context

Under [ADR 0041](0041-a-reached-bound-records-a-fact-on-first-hit-and-opens-its-linked-step.md), `step_bound_blocked` treated a bounded step as blocked as soon as `count >= effective_limit` or the bound was locked, while `needs::bound_reached_met` gated linked bounds (`BoundRule::Linked`) on membership in `reached_bounds` (written only when a live failing submission of the bounded step committed `bound-limit-reached`). On case c-000671 (reopen 2/2 after a spec move), rehearsing `Reopen` (`--dry-run`) returned `BOUND_REACHED` without writing `bound-limit-reached`, while `bound-reached(reopen)` remained pending and refused `LoopEscalation` with `UNSATISFIED_NEED`. The seat was trapped between two disagreeing predicates.

Two additional edge cases existed across spec-version moves:

1. If a move lowered a bound's `max` below the case's existing `count`, `bound_outcome` classified the next live attempt as `FirstHit` and staged `bound-limit-reached`, which `steps::apply_bound_limit` refused with `ReplayError::InvalidBound` because it required `count == limit.get()`.
2. If a case recorded `bound-limit-reached` on one spec version and then moved to a spec version that raised `max` above `count`, `moves::apply_move` kept the stale key in `reached_bounds`, suppressing `FirstHit` when the new higher limit was later reached.

## Decision

1. **One predicate for bound exhaustion.** `needs::bound_reached_met` delegates directly to `steps::step_bound_blocked` (`locked || count >= effective_limit`) for all cases, removing the `BoundRule::Linked` branch in `needs.rs`. Every reader of `bound-reached` (`eval_need`, `next_steps`, `brief`, `admission`, and `verify_step_decision`) agrees with the bound check: as soon as a step would be refused with `BOUND_REACHED`, any `bound-reached` need targeting that step holds immediately and its remedy step is payable without a prior failing live attempt.
2. **Replay-safe linked-bound detection.** `queries::need_reachable_for_debt` (used only by `bound_opens_owner_step` and `steps::links_at_limit`) continues to check `rec.reached_bounds.contains(&key)` for `NeedSpec::BoundReached`, and `bound_outcome` in `engine_commit.rs` is unchanged. A live `FirstHit` on the exhausted step still commits `bound-limit-reached`, drops the exhausted step from debts, keeps unlinked and wrong-state `Hold`/`Abort` resolution intact, and preserves exact replay of every previously recorded trail.
3. **Spec-version moves across bound limits.**
   - `steps::apply_bound_limit` accepts `count >= limit.get()` (rejecting only `count < limit.get()`) so a first hit after a move lowers `max` below `count` commits and replays cleanly.
   - `moves::apply_move`, after recomputing `effective_bounds` and `bound_rule`, prunes `reached_bounds` to retain only keys that are locked or whose count is still at or above the adopted effective limit. Pruned keys are recorded in `legacy_reached_bounds` and consulted only during replay (`BoundReachMode::Replay`) for historical `step-taken` evaluation and historical linked bound-hit classification (`legacy_linked_pending` promoted only when a subsequent recorded fact requires the linked classification), so trails written before this change replay cleanly while all live submissions, debts, `next_steps`, and post-hit states agree with the current predicate.

## Consequences

- A case whose bounded step is at or past its effective limit can pay its `bound-reached` remedy step directly, including when bounded steps span a spec-version move or a move lowers `max` below `count`.
- When a spec-version move raises `max` above `count`, `bound-reached` returns to unmet until the new limit is reached, and a subsequent live hit records `bound-limit-reached` cleanly.
- Existing trails, unlinked `Hold`/`Abort` resolution, and all formal engine invariants continue to hold without migrating trail records on disk.

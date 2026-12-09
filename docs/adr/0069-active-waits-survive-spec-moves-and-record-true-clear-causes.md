# ADR 0069: Active waits survive spec moves and record true clear causes

## Status

Accepted. User, 2026-12-09 (CLI certification Row A, case `c-001068`). Amends [ADR 0068](0068-telar-wait-and-telar-withdraw-amend-the-verb-set.md) §1.4.

## Context

Under [ADR 0068](0068-telar-wait-and-telar-withdraw-amend-the-verb-set.md) §1.4, moving an open case to a newly adopted spec (`case-moved`) unconditionally cleared any active wait and recorded `case-wait-cleared` with `cause: "step-taken"`, and hitting a bound limit (`bound-limit-reached`) also recorded `cause: "step-taken"`.

Recorded waits name open cases (`--on`) and observed checks (`--check`), not spec states. Clearing valid waits on every spec install needlessly woke waiting seats and forced them to re-record identical waits, while recording `"step-taken"` hid the real reason a wait cleared on an invalidated spec move or a bound-limit hit.

## Decision

1. **Active waits survive spec moves.** Moving an open case (`case-moved`) preserves its `active_wait` intact with no `case-wait-cleared` fact emitted whenever every wait target remains valid under the adopted spec: every `case` target stays valid, and every `check` target stays valid when the check remains declared with kind `observed` and its input schema still accepts the recorded arguments.
2. **True wait-clear causes.** `WaitClearCause` adds `SpecMoved` (`"spec-moved"`) and `BoundLimit` (`"bound-limit"`):
   - A `case-moved` that invalidates a waited `check` target clears that case's wait in the same batch with `cause: "spec-moved"`.
   - A `bound-limit-reached` on a waiting case clears its wait in the same batch with `cause: "bound-limit"`.
   - Taking a step keeps `cause: "step-taken"`, replacing a wait keeps `cause: "replaced"`, and settling the last target keeps `cause: "settled"`.
3. **Historical trail replay compatibility.** Trails written before this change recorded `case-wait-cleared` with `cause: "step-taken"` inside `case-moved` and `bound-limit-reached` batches. Replay accepts those legacy clears strictly within the matching `case-moved` or `bound-limit-reached` batch on every replay path—including `restage_batch` when the batch also carries due acknowledgment misses—while continuing to refuse out-of-batch, tampered, or post-replacement `step-taken` clears.

## Consequences

- Installing a new spec version keeps recorded waits in force across `telar update` and `telar host`, avoiding unnecessary seat wakes.
- `telar.trail/1` adds two additive `case-wait-cleared` causes (`spec-moved` and `bound-limit`).
- Existing live trails replay unchanged without rewriting stored facts.

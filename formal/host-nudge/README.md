# Host nudge rule (P1)

Formal `tla-ts` model of the per-seat-thread nudge rule for `telar host` (acceptance for #126).

## Rule

On each pass for a seat thread:

1. Read the seat's work: `(debts, unread)` only.
2. Compute its digest and compare it with the single last digest written for that thread.
3. Write the new digest on every pass, including when the seat has no work.
4. Tell the seat thread only when the digest differs from the previous value and the seat has work (at least one debt or one unread message).

## Properties (P1)

| Property | Formula | Meaning |
|---|---|---|
| Liveness (within one pass) | `WokenWithinOnePass`, `EventuallyWoken` | A seat with a debt or unread message is woken on the next pass, and under weak fairness on `Pass(s)` is eventually woken unless the work clears first. |
| No repeat | `NoRepeat`, `NoWakeWithoutWork` | A seat is never woken twice for the same `(debts, unread)` state, even when visible case states change, and is never woken without work. |
| Recurrence | `RecurrenceWakes` | A `(debts, unread)` state that recurs identical after a pass observed any different state (including no work) wakes the seat again. |

## Checked designs

- `HostNudge.cfg` (`Mode = "last_work"`): stores the single last digest of `(seat, debts, unread)` and overwrites it on every pass including empty work. Exhaustively checks all reachable states for two seat threads; all invariants and `EventuallyWoken` hold.
- `HostNudgeToldSet.cfg` (`Mode = "told_set"`): stores a set of every digest ever told. Violates `RecurrenceWakes` (and `WokenWithinOnePass`) once previously told work clears, a pass runs, and the same work returns.
- `HostNudgeWithCaseState.cfg` (`Mode = "with_case_state"`): includes visible `caseState` in the digest. Violates `NoRepeat` when `caseState` changes while `debts` and `unread` are unchanged.

## Boundary

A pass loop that digests only the current `(debts, unread)` snapshot detects every recurrence separated by at least one pass observing an intervening work state (empty or different). A round-trip `W -> W' -> W` that starts and finishes completely between two consecutive passes leaves the snapshot unchanged and is outside what a snapshot digest can observe.

## Run it

`just formal` runs `HostNudge.tla` through `pnpm dlx tla-ts` against all three configurations and verifies that `HostNudge.cfg` passes while both failed designs fail with their expected invariant violation.

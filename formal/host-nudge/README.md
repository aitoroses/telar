# Host single-wake Turn rule

Formal `tla-ts` model of the per-seat-thread single-wake Turn rule for `telar host`.

## Rule

A seat thread is either `idle` or `busy`. `Pass(s)` runs only when the thread is `idle`. A wake moves `pendingWake` to `TRUE`; `Wake(s)` moves the thread from `idle` to `busy`; `TurnEnds(s)` returns it to `idle` with the work either changed or unchanged and advances the thread's completed-turn marker.

On each idle pass for a seat thread:

1. Read the seat's actionable work: `(waiting debts, unread)` only; debts with `waiting: false` are ignored.
2. Compute its digest and compare it with the single last digest written for that thread.
3. Write the new digest on every idle pass, including when the seat has no work (which clears `phase` to `Clear` and clears any stuck notice).
4. If the seat has actionable work and the digest differs from the previous digest, send one wake (`phase = "Woken"`, recording the thread's current turn marker).
5. If the seat has actionable work, the digest matches the previous digest, and the turn started by the wake has not ended, do not wake again.
6. If the seat has actionable work, the digest matches the previous digest, and the turn started by the wake has ended while `phase = "Woken"`:
   - mark `phase = "Stuck"` immediately and emit one stuck notice for the episode, with zero further wakes and zero additional notices while work remains unchanged.

## Properties

| Property | Formula | Meaning |
|---|---|---|
| Liveness | `Liveness`, `ActedWithinOnePass` | `(thread = "idle" /\ HasWork) ~> (thread = "busy" \/ ~HasWork \/ phase = "Stuck")`, and every idle pass with work leaves the seat woken or `Stuck`. |
| No repeat | `NoRepeat`, `NoWakeWithoutWork`, `NoStuckWithoutWork` | No second wake for the same `(waiting debts, unread)` work while the turn the wake started has not ended, even when visible case states or non-waiting debts change; never wakes or marks stuck without waiting debts or unread messages. |
| Single wake and single notice | `StuckBounded`, `NeverStuck` (violated) | Unchanged work gets at most one wake (`wakesSameWork <= 1`), transitions immediately to `Stuck` after an unchanged turn ends, raises at most one stuck notice (`noticesSameWork <= 1`), and never wakes while `Stuck`. |
| Recurrence | `RecurrenceWakes` | A `(debts, unread)` state that recurs identical after an idle pass observed any different state (including no work) wakes the seat again. |

## Checked designs

- `HostNudge.cfg` (`Mode = "turn_then_stuck"`): proves all invariants and `Liveness` exhaustively over all reachable states.
- `HostNudgeTwoMover.cfg` (`Mode = "turn_then_stuck"`, `TwoMoverDebts = {"tm1"}`): proves all invariants and `Liveness` exhaustively with a two-mover state alongside single-mover and non-waiting debts, ensuring the seated mover is woken.
- `HostNudgeReachesReported.cfg` (`Mode = "turn_then_stuck"`, `INVARIANT NeverStuck`): fails on an unchanged turn ending idle (initial wake -> turn ends unchanged -> `Stuck`), proving `Stuck` is reachable.
- `HostNudgeToldOnce.cfg` (`Mode = "told_once"`): stores one last digest written on every idle pass without stuck detection. Violates `Liveness` when a turn ends with the work unchanged.
- `HostNudgeToldSet.cfg` (`Mode = "told_set"`): stores a set of every digest ever told. Violates `RecurrenceWakes` once previously told work clears, an idle pass runs, and the same work returns.
- `HostNudgeWithCaseState.cfg` (`Mode = "with_case_state"`): includes visible `caseState` in the digest. Violates `NoRepeat` when `caseState` changes while `debts` and `unread` are unchanged and the turn started by the wake has not ended.
- `HostNudgeWithNonWaiting.cfg` (`Mode = "with_non_waiting"`): includes `waiting: false` debts in the wake condition and digest. Violates `NoWakeWithoutWork` (and can mark a seat stuck without waiting work).
- `HostNudgeSkipTwoMover.cfg` (`Mode = "skip_two_mover"`): treats a two-mover state debt as `waiting: false`. Violates `ActedWithinOnePass` (and `Liveness`) because the seated mover is never woken.

## Run it

`just formal` runs `HostNudge.tla` through `pnpm dlx tla-ts` against all eight configurations and verifies that `HostNudge.cfg` and `HostNudgeTwoMover.cfg` pass, `HostNudgeReachesReported.cfg` reaches `Stuck`, and each of the five incomplete/failed designs (`told_once`, `told_set`, `with_case_state`, `with_non_waiting`, `skip_two_mover`) violates its expected property.

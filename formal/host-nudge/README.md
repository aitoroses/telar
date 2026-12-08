# Host nudge rule (P1)

Formal `tla-ts` model of the per-seat-thread nudge rule for `telar host` (acceptance for #126).

## Rule

A seat thread is either `idle` or `busy`. `Pass(s)` runs only when the thread is `idle`. A tell queues a wake; `Wake(s)` moves the thread from `idle` to `busy`; `TurnEnds(s)` returns it to `idle` with the work either changed or unchanged and advances the thread's completed-turn marker.

On each idle pass for a seat thread:

1. Read the seat's work: `(waiting debts, unread)` only; debts with `waiting: false` are ignored.
2. Compute its digest and compare it with the single last digest written for that thread.
3. Write the new digest on every idle pass, including when the seat has no work (which clears attempts and stuck status).
4. If the seat has work and the digest differs from the previous digest, send an initial wake (`attempts = 1`, recording the thread's current turn marker, clearing stuck status).
5. If the seat has work, the digest matches the previous digest, and the turn started by the last wake has not ended, do not tell again.
6. If the seat has work, the digest matches the previous digest, and the turn started by the last wake has ended:
   - at `attempts = 1`: send one re-wake ("your turn ended with this still owed", `attempts = 2`, recording the new turn marker).
   - at `attempts = 2`: mark the seat `reported` (stuck) and arm a backoff timer (`backoffDue = FALSE`, `stuckInFlight = FALSE`).
7. While `reported` with the same digest:
   - while `~stuckInFlight` and `~backoffDue`, do not tell; once `BackoffFires` sets `backoffDue = TRUE`, send a stuck re-wake (`stuckInFlight = TRUE`, `backoffDue = FALSE`, recording the new turn marker).
   - while `stuckInFlight` and the turn has not ended, do not tell again (`NoRepeat`).
   - when the stuck re-wake turn ends with the same digest, clear `stuckInFlight` and re-arm the next backoff interval.
   - if work clears or the digest changes on any pass, exit `reported` immediately and reset `stuckInFlight` and `backoffDue`.

## Properties (P1)

| Property | Formula | Meaning |
|---|---|---|
| Liveness | `Liveness`, `ActedWithinOnePass`, `StuckEventuallyRewakes` | `(thread = "idle" /\ HasWork) ~> (thread = "busy" \/ ~HasWork \/ reported)`, every idle pass with work leaves the seat woken or `reported`, and every stuck seat with work eventually wakes again (or clears / leaves `reported`) once backoff fires. |
| No repeat | `NoRepeat`, `NoWakeWithoutWork`, `NoStuckWithoutWork` | No second wake for the same `(waiting debts, unread)` work while the turn the last wake started has not ended (including during an in-flight stuck re-wake), even when visible case states or non-waiting debts change; never wakes or marks stuck without waiting debts or unread messages. |
| Backoff-gated stuck re-wake | `StuckBackoffGated`, `StuckBounded`, `NeverReported` (violated) | Unchanged work gets at most one immediate re-wake before reaching `reported`, and once `reported` is never re-woken for the same work before `BackoffFires` or while `stuckInFlight`. |
| Recurrence | `RecurrenceWakes` | A `(debts, unread)` state that recurs identical after an idle pass observed any different state (including no work) wakes the seat again. |

## Checked designs

- `HostNudge.cfg` (`Mode = "rewake_then_stuck"`): proves all invariants and `Liveness` exhaustively over all reachable states.
- `HostNudgeTwoMover.cfg` (`Mode = "rewake_then_stuck"`, `TwoMoverDebts = {"tm1"}`): proves all invariants and `Liveness` exhaustively with a two-mover state alongside single-mover and non-waiting debts, ensuring the seated mover is woken.
- `HostNudgeReachesReported.cfg` (`Mode = "rewake_then_stuck"`, `INVARIANT NeverReported`): fails on incident 4's shape (initial wake -> turn ends unchanged -> one re-wake -> turn ends unchanged -> `reported`), proving `reported` is reachable.
- `HostNudgeToldOnce.cfg` (`Mode = "told_once"`): stores one last digest written on every idle pass without re-wake or stuck reporting (the rule merged in `telar-guild#95`). Violates `Liveness` when a turn ends with the work unchanged.
- `HostNudgeToldSet.cfg` (`Mode = "told_set"`): stores a set of every digest ever told. Violates `RecurrenceWakes` once previously told work clears, an idle pass runs, and the same work returns.
- `HostNudgeWithCaseState.cfg` (`Mode = "with_case_state"`): includes visible `caseState` in the digest. Violates `NoRepeat` when `caseState` changes while `debts` and `unread` are unchanged and the turn started by the last wake has not ended.
- `HostNudgeWithNonWaiting.cfg` (`Mode = "with_non_waiting"`): includes `waiting: false` debts in the wake condition and digest (the S4 incident-1 bug). Violates `NoWakeWithoutWork` (and can mark a seat stuck without waiting work).
- `HostNudgeSkipTwoMover.cfg` (`Mode = "skip_two_mover"`): treats a two-mover state debt as `waiting: false` (the S4 incident-8 bug). Violates `ActedWithinOnePass` (and `Liveness`) because the seated mover is never woken.

## Boundary

A pass loop that digests only the current `(debts, unread)` snapshot while the thread is idle detects every recurrence separated by at least one idle pass observing an intervening work state (empty or different). A round-trip `W -> W' -> W` that starts and finishes within one busy turn (or between two idle passes) leaves the snapshot unchanged and is outside what a snapshot digest can observe.

## Run it

`just formal` runs `HostNudge.tla` through `pnpm dlx tla-ts` against all eight configurations and verifies that `HostNudge.cfg` and `HostNudgeTwoMover.cfg` pass, `HostNudgeReachesReported.cfg` reaches `reported`, and each of the five incomplete/failed designs (`told_once`, `told_set`, `with_case_state`, `with_non_waiting`, `skip_two_mover`) violates its expected property.

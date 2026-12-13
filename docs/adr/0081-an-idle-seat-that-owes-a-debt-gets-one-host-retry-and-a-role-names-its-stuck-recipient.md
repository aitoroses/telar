# ADR 0081. An idle seat that owes a debt gets one host retry, and a role names its stuck recipient

## Status

Accepted. 2026-12-13. Amends the ACP turn of [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md) for #544, under [ADR 0080](0080-a-paid-acp-turn-is-identified-by-seat-and-ordinal-and-recovered-exactly-once.md).

## Context

An ACP turn that ends idle on unchanged work stops the seat: the turn record goes `Stuck` (`ended idle without acting`), one stuck notice goes to `seating.onStuckRole` or the first eligible role, and the seat gets no paid turn until its work changes (c-000435). A seat that still owes a build or an answer then waits on that single notice. In practice the chief of staff woke such seats by hand with a message, and a case could wait for hours on one unread notice. `seating.onStuckRole` names one recipient for every role, so an installation cannot send a builder's stop to the lead of its case while it keeps another recipient for other roles.

## Decision

1. **One host retry for an idle seat that owes a debt.** When an ACP runtime seat's turn ends idle on the same work digest and the seat owes at least one non-standing debt, the host records the stop with a pending retry at the pass time plus 300,000 ms (`IDLE_RETRY_DELAY_MS`) and sends no notice. From that time, the next pass starts one more turn. Its prompt starts with a fixed line: the last turn ended without acting, the debt below is still open, pay it with `telar answer` or record why with `telar wait`. The rest of the prompt is the normal debt listing. The retry is a normal turn: it is admitted, identified under ADR 0080 D1, staged, settled and priced once.
2. **No second retry.** The retry's turn record carries `idleRetry: sent`. If that turn also ends idle on the same digest, the host marks the seat stuck and sends the stuck notice, and starts no further automatic turn until the work changes. The pending or sent state lives in `turns/<seat>.json`, so a host restart never repeats the retry. The mark holds on that digest through everything that relaunches the retry: an interrupted launch, a failed or rate-limited retry turn that the failure path wakes again, and a failover to the next profile. Each of these is the same retry, with the same first line. A relaunch on changed work is a normal turn.
3. **A work change clears it.** A work change is a change of the seat's work digest that the host treats as new work: a new unread message, a new or changed debt, or a reset turn. It clears a pending or spent retry and follows the normal decision, so a later idle stop on new work gets its own retry. A read that c-000435 treats as a drained inbox, with the debts unchanged and the inbox empty, is not new work, so a pending or spent retry stands through it. Clearing it there would leave a stuck record whose notice was held back for the retry, and the seat would stall with no notice.
4. **No debt, no retry.** A seat whose work holds no non-standing debt (unread messages only, standing debts only, or nothing) keeps the c-000435 rule: no paid turn until its work changes. The bb and polled runner paths keep their decision unchanged.
5. **A role names its stuck recipient.** `seating.roles.<role>.onStuckRole` names the first recipient of the stuck notices of that role's seats, and overrides `seating.onStuckRole` for them. It is checked against the declared roles like `seating.onStuckRole`. Without it, routing is unchanged. The recipient seat is the role's seat on the stuck case or its nearest open ancestor, so an installation can send a builder's stop to the lead of its case. telar names no installation role: an installation sets the field in its seating.

The delay and the count are constants. A configurable delay or count is out of scope.

## Consequences

A seat that ends idle while it owes a debt costs at most one extra priced turn before a person or a lead hears of it, and no one wakes it by hand. `telar status` shows a pending retry as stuck with `ended idle without acting; host retries at <time>`. The stuck notice now arrives about 5 minutes after the first idle turn instead of at once. An installation that wants its leads to hear of stops sets `onStuckRole` on its outcome roles; telar-guild's default seating follows in its own change.

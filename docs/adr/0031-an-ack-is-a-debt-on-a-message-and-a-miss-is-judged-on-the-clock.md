# An ack is a debt on a message, and a miss is judged on the clock

## Status

Amended.

2026-11-28 · [telar#55](https://github.com/aitoroses/telar/issues/55) (T9a); extends [ADR 0022](0022-authority-comes-from-the-seat-never-from-the-payload.md), [ADR 0024](0024-replay-and-live-share-one-evidence-reducer.md) and [ADR 0030](0030-message-delivery-is-a-fact-gated-by-a-send-hook.md).

A message can ask for an answer by a deadline. [ADR 0030](0030-message-delivery-is-a-fact-gated-by-a-send-hook.md) records that the message reached a seat. Two things were open: what its receiver owes, and when a missing answer counts. A debt was one shape per state and role on an open case. The step that closes a case often sends the message, so the receipt outlives the case. The core also has no timer: it runs only when a caller calls it, and replay must reach the verdict the live run did ([ADR 0024](0024-replay-and-live-share-one-evidence-reducer.md)).

On 2026-11-28 the maintainer, running the T9a build on the User's (Aitor) handover, chose that an ack is a debt whose subject is a message, and that a miss is judged on the clock the engine reads for each batch.

- **A debt has a subject.** `DebtSubject::State` is the debt of a case's state, one shape per state and role as [ADR 0022](0022-authority-comes-from-the-seat-never-from-the-payload.md) says. `DebtSubject::Message(id)` is the debt of one message whose effective ack is `answer`, owed by its `to_role` until the ack is met or a final `open` miss hands it off. An answer names its subject, so it pays that debt and no other.
- **A receipt outlives its case.** Message debts are listed on closed and cancelled cases too, and a message answer is not refused with `CASE_NOT_OPEN`. Its guard checks the case, the seat and the seat's eligibility, never the phase. A closed case still refuses a state answer, a new message and a cancel. A seat bound after the close is delivered the open ack, so a seat handoff can pay it.
- **The refusals keep ADR 0022's order.** Case, seat, closed seat, eligible seat, then debt open, then shape, then role, then `MESSAGE_NOT_DELIVERED`. The delivery check comes last and runs after any due redelivery in the same batch, because a miss can deliver the message to the seat just before it answers.
- **A deadline is judged at the start of every batch.** Before a batch's own input applies, the engine records `ack-missed` for each unmet ack whose deadline is strictly before the batch's time, then runs that miss's action. A receipt at the deadline still meets the ack. A miss is a fact in the trail, so replay re-stages the batch at its recorded time and needs no timer. A trail that leaves out a due miss fails.
- **The role comes from the seat.** The `message-acked` fact carries the role of the seat that answered. Replay refuses a fact whose role is not the seat's and the message's `to_role`.

An ack never moves a case. A protocol that waits on a message keeps using the `message` need.

## Amended

[ADR 0053](0053-a-case-telar-opens-for-another-case-opens-under-it.md) opens a miss case under the case it serves, not at the root.

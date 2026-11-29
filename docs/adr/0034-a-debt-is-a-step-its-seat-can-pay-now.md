# ADR 0034: A debt is a step its seat can pay now

## Status

Accepted. Narrows which debts [ADR 0022](0022-authority-comes-from-the-seat-never-from-the-payload.md) and [ADR 0031](0031-an-ack-is-a-debt-on-a-message-and-a-miss-is-judged-on-the-clock.md) list for a seat.

## Context

A state debt listed every step from the case's state whose answer need names the role, after checking only the step's bound, children and bound-reached needs. Authorization and check needs counted as always met. So a seat was shown steps it could never pay:

- telar-guild's `close-despite-regression` was listed for `user` and `chief-of-staff` on projects whose class authorizes neither (L1).
- `end-at-released` was listed on `released` before its observed check had passed, and every answer was refused (N2).
- A receipt debt was listed for every seat of the message's `to_role`, also a seat the send hook withheld the message from, which `MESSAGE_NOT_DELIVERED` refuses.

`telar scenario explore` (R3) will submit every listed debt and treat a refusal as a defect, so the list has to be honest first.

## Decision

A debt is listed for a seat only when that seat, answering now, can meet the step's needs. Per need:

1. **Answer.** The role is in the need's roles and the seat holds its `seatLabel`, as before.
2. **Authorization.** The class resolves from the case's pinned spec: `class` directly, or `classFromCaseField` read from the case data and in `allowedClasses`. The role is in the class's `authorizedRoles`, or is delegated for a role that is away now. Admission and the debt share one rule, `role_authority`.
3. **Observed check.** The check has passed for the step's current arguments. A failed or missing observation hides the debt until a pass is observed.
4. **Computed check.** It stays possible. A query cannot run a plugin, so the answer runs it.
5. **Receipt.** A seat sees a message's receipt debt only when the message was delivered to that seat.
6. **Children, bound and bound-reached needs** keep their earlier rule.

`Engine::debts`, the case-level list with no seat, keeps every receipt debt of the case, because it says what the role owes, not what one seat can pay.

Debts stay queries. No fact or marker is added, and the T8a linked-bound rule (`bound_opens_owner_step`) still decides facts with the earlier reachability rule, so old trails replay unchanged.

## Consequences

- A seat's debt list changes with role availability and with observed checks, without a new case fact. Replay agrees, because both read the same table.
- A withheld seat whose redelivery is due sees the receipt debt after the clock batch that delivers it. ADR 0031 still accepts its answer in a batch whose due redelivery delivers it first.
- A case can now be open while no seat holds a debt on it, for example an authorization step whose class no seated role meets. R3 reports that world as stranded instead of listing a debt nobody can pay.
- An authorization need inside `any` is judged by the same role rule, although the engine does not yet accept an authorization proof there.

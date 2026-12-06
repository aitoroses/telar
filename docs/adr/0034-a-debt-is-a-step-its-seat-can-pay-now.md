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

A debt is listed for a seat only when that seat, answering now, can meet the step's needs. The query runs the need rule that submission runs (`eval_step_needs`), with the evidence submission would have: an answer from the seat's role and labels, the authorization proof `check_step_auth` would build, no message, and each computed check assumed to pass. Per need:

1. **Answer.** The role is in the need's roles and the seat holds its `seatLabel`, as before.
2. **Authorization.** An answer carries a proof only for the step's first top-level authorization need (`StepSpec::authorization`). Its class resolves from the case's pinned spec (`AuthorizationTarget::resolve_class`): `class` directly, or `classFromCaseField` read from the case data and in `allowedClasses`. The role is in the class's `authorizedRoles`, or is delegated for a role that is away now. Spec admission, submission, replay and the debt share one rule, `ClassDecl::role_authority`. An authorization need inside `any` has no proof of its own, so it counts as unmet and only another branch of the `any` can make the step payable.
3. **Observed check.** The check has passed for the step's current arguments. A failed or missing observation hides the debt until a pass is observed.
4. **Computed check.** It stays possible when its arguments resolve from the case data. A query cannot run a plugin, so the answer runs it. A check whose arguments do not resolve is never evaluated, so it hides the debt.
   Amended 2026-12-06: a `telar.std` computed check is evaluated on the case's current data. When it gives the opposite of its `expect`, or every branch of an `any` is so ruled out, the step is ruled out: it is not listed, admission refuses it, and submission refuses it too. Admission runs submission's computed-check pass in submission's order: each resolved check's arguments are validated, then a std check is evaluated. So for a ruled-out step whose computed needs are all `telar.std`, admission refuses with submission's code and reason, and invalid arguments on any of its std checks refuse with `INVALID_CHECK_ARGS` ahead of `UNSATISFIED_NEED`, from both paths. When a ruled-out step also holds a plugin computed check, the two codes may differ: admission skips the plugin check, because a query does not run a plugin, and submission runs it and can stop at its `EVALUATOR_FAILED` first. A plugin computed check stays possible in a query. So a step the std checks do not rule out is listed and admission accepts it if the step otherwise meets the listing and admission rules, and submission can still refuse it when its plugin check fails or errors, for example with `EVALUATOR_FAILED`. A std evaluator reads only its arguments, and the case data changes only in a batch, so the listing changes only with the data.
5. **Message.** An answer carries no message, so a step with a message need is not an answer debt.
6. **Receipt.** A seat sees a message's receipt debt only when the message was delivered to that seat.
7. **Children, bound and bound-reached needs** keep their earlier rule. A step to a final state is hidden while the case has an open child, because submission refuses it with `OPEN_CHILDREN_REMAIN`.

`Engine::debts`, the case-level list with no seat, filters its state debts by the same rule for each role, without seat labels, so a role that cannot pay now is not listed there either. It keeps every open receipt debt of the case, because a receipt is owed by the role whichever seat was delivered the message.

**R3 fix 2.** A move is a candidate that admission itself accepts: a seat's debt lists a variant, `Engine::payable_answer_needs` lists a role, its labels and a variant, and `Engine::message_moves` lists a seat and a message kind exactly when `Engine::admission` accepts that seat, case and variant or message kind, running submission's own checks in submission's order and stopping only at the payload's shape and validators. So the variant is judged against the whole step it selects, with every answer need on it, and a step whose bound is locked or already reached is not a move. `Engine::debts` judges each role the same way, with a seat bound to the case that holds the labels the variant's step names.

Debts stay queries. No fact or marker is added, and the T8a linked-bound rule (`bound_opens_owner_step`) still decides facts with the earlier reachability rule, so old trails replay unchanged.

## Consequences

- A seat's debt list changes with role availability and with observed checks, without a new case fact. Replay agrees, because both read the same table.
- A withheld seat whose redelivery is due sees the receipt debt after the clock batch that delivers it. ADR 0031 still accepts its answer in a batch whose due redelivery delivers it first.
- A seat's debt can list fewer variants than before R3 fix 2: a variant that another answer need of its step refuses is no longer listed, and nor is a step whose bound is locked or already reached.
- A case can now be open while no seat holds a debt on it, for example an authorization step whose class no seated role meets. R3 reports that world as stranded instead of listing a debt nobody can pay.

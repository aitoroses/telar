---
name: core-formal
description: Exhaustively checks telar-core's engine promises (live and replay agree, one batch per call, refusals change nothing, children end before their parent, a reached bound is always payable, every due ack miss is recorded once, a receipt needs a delivery, a blind case admits only its case seat, a keyed seat owes exactly under its key, replay reads only the case-opened markers a writer wrote, every debt a seat is shown it can pay, every listed move is a move submission takes, the engine's open receipts match the trail, the rules in force are the last rules-adopted and replay refuses one without its artifact) and the exact-JSON number rule. Use when a change touches crates/telar-core/src/case/, crates/telar-core/src/trail/, or crates/telar-core/src/protocol/lib/jcs.rs, or when asked whether those promises still hold.
---

# telar-core formal checks

Three checks run the real code, not a model of it:
- `crates/telar-core/tests/formal/explore.rs` is a bounded model check of `Engine`. telar-core is pure and synchronous (rule A2), so every interleaving is a sequence of calls. A breadth-first search runs every sequence of calls from a fixed set up to a depth, merges states that look the same, and checks every property after every call, so the first failure is a shortest counterexample. It runs three worlds: the base world of E1–E6 and E8, a smaller ack world for acks, deadlines and receipts (E9–E13, E17) that keeps its state space bounded, and a blind world for E14, E18 and E21. E20 runs in every world.
- `crates/telar-core/tests/formal/explore_decisions.rs` runs every input of two small computed-check specs live, forges each trail live writes (another open value, a flipped plugin answer, a dropped check, a swapped step) and replays every forgery.
- `crates/telar-core/tests/formal/number_rule.rs` is a proptest of the exact-JSON reader. It compares the reader against an oracle written independently from Rust's float parsing and formatting. The seed is fixed, so every run checks the same 4,096 cases per property.

## Properties

Each property has a seeded bug in `mutants/` that makes it fail. The `expect:` line of each patch is the text the failure prints.

| Id | Property | Harm if broken |
|---|---|---|
| E1 | After every call that appends, replaying the trail gives exactly the live cases, seats, availability, debts, seat views and awaited checks. | A restart shows a different world than the one users acted on. |
| E2 | Each call leaves earlier trail entries unchanged and appends at most one batch, under a fresh batch id. An accepted call appends exactly the entries it returns, and never none. | The trail stops being an append-only log of atomic steps. |
| E3 | A refused call changes no state or debts and appends nothing. The one exception is `BOUND_REACHED`, which appends exactly the entries it returns, compared entry by entry. | A refusal leaves half a step in the trail, or callers miss entries. |
| E4 | No call fails with `STORE_ERROR`, `REPLAY_ERROR` or `STEP_LOOP_LIMIT`. | The engine staged a fact its own reducer refuses, so the user gets an internal error instead of a refusal. |
| E5 | No case is closed or cancelled while a descendant opened before it ended is open, and no case rests in `FinalPendingEffects` between calls. Only a miss case opens under a case that has ended ([ADR 0053](../../../docs/adr/0053-a-case-telar-opens-for-another-case-opens-under-it.md)), and the ack world must reach one. | A parent ends with live children, or a batch ends half done. |
| E6 | When a case owes a bound debt, both `Hold` and `Abort` from the owing role are accepted, `Hold` clears the debt and locks the bound so it never reaches its limit again on that case, and `Abort` cancels the case and all its descendants. | A bounded case gets stuck with a debt nobody can pay. |
| E7 | Replay accepts a trail exactly when live writes it, over every open value and plugin answer of the two specs in `explore_decisions.rs` and every forgery of their trails. | Replay accepts a trail live could never write, such as an exit taken where two hold, a blocked exit whose check is false, or two answers to one plugin evaluation. |
| E8 | The explored spec declares `hooks.send` with a gate that denies some messages. Every message to an eligible seat records its hook observation and then `message-delivered` or `message-withheld` in the same batch, and the explorer reaches both outcomes. Every hook call carries the origin the message's `message-recorded` fact records, at the first attempt, at seat-bound catch-up and at every redelivery. | A denied or delivered message leaves no fact, so replay and the seat disagree about what was sent. Or the hook judges a direct send as a step's, so a policy that refuses direct sends lets one through. |
| E9 | In the ack world, after every call that appends, each ack has recorded its misses once per attempt, in attempt order, and none is overdue. No miss comes at or before its deadline (`within` plus one ms), after the ack is met, or beyond the policy. A message the hook withheld from every settled seat runs no miss until a later seat is delivered, and its deadline then counts from that delivery. The oracle reads only the trail, so it does not share the engine's due-miss rule. | A seat is never woken again, or no case opens for a missed ack, or one attempt runs twice, and replay still agrees because it runs the same rule. |
| E10 | A `read` or an `answer` ack from a seat is accepted exactly when the trail shows that seat holds the message, on an open or a closed case, and otherwise refused with the code of the first failing check, after the due misses of that batch. A redelivery in the same batch counts. | A withheld seat acts on a message it never got, or a closed case refuses a receipt it owes. |
| E11 | The ack debts of each case are exactly the open `answer` acks the trail leaves unpaid and not exhausted. | A met or exhausted ack is still owed, or an open one is not. |
| E12 | A parent whose step waits on its children's state moves as soon as all its children reach that state. | A child's state change does not reach its waiting parent. |
| E13 | In the ack world, after every call that appends a re-staged batch (one that starts with `clock-advanced`, `message-read`, `message-acked` or `ack-missed`), replay refuses the trail when the batch's last entry gets another fact id, its first entry another provenance method, or its copied host input (a `bound-limit-reached` here) another provenance method. | Replay compares a re-staged batch on fewer fields than live writes, or copies a host input's provenance from the recording, so a trail with a phantom message id or a rewritten provenance reopens. |
| E14 | After every call, each recorded answer and each seat debt on a case whose view for the seat's role is `blind` (read from the spec, not the engine) belongs to a seat bound to that case. In the blind world `conv` is blind for `owner`, which is bound by field `area` (`area=alpha`) and also holds a seat bound to the root case. | An all-seeing or keyed seat answers a blind reading it was not seated for, and replay agrees because it runs the same predicate. |
| E15 | In the ack and blind worlds, after every call that appends a `case-opened`, replay refuses each forgery of the batch that sets one open's four markers (`links_bounds`, `tracks_delivery`, `send_origin`, `blind_case_bound`) to a combination no single writer version gives every open of that batch. The oracle is its own table of the five writer versions (unmarked, T8a, T6a, origin, blind), with `links_bounds` written only for a protocol that links bounds. | Replay accepts a marker set no engine wrote, such as `blind_case_bound` without `send_origin`, and runs the case under rules no writer chose for it. |
| E16 | In every world, an answer or an ack by a seat that targets a debt the seat was shown before the call is accepted, or refused only with `BOUND_REACHED`. A call whose batch carries a due miss is skipped, because the miss changes the debts before the answer is judged. The search must reach a refused authorization the seat was not shown, a refused `Waive` (an authorization inside `any`) the owner was not shown, a `Waive` paid by the other branch of its `any` once a child has ended, a refused `Abandon` (a step to a final state) the owner was not shown while a child is open and, in the ack world, a refused ack from a withheld seat that was not shown the receipt. | A seat is shown a debt it cannot pay, such as a step its role's class does not authorize, an authorization no answer can prove, a final step while children are open, or a receipt for a message withheld from it, and a caller that pays what it is shown is refused. |
| E17 | In the ack world, after every call that appends, `Engine::open_receipts` lists exactly the receipts the trail leaves owed or withheld, each with its case, role, ack kind, delivered seats and deadline (none while withheld), and `Engine::next_deadline` is the earliest of those deadlines. The oracle is E9's trail reading. A disagreement does not stop the search: the first one fails the run after the search ends, so every other property keeps its own seeded bug. Its own seeded bug is an expected miss today: E19 fails first on it, because the deadline on a withheld receipt also marks a debt waiting, and that stops the search before E17 reports. The fix is a seeded bug that only E17 sees; until then `mutants/expected-misses.tsv` lists it. | A caller that reads the open receipts, such as `telar explore`, advances the clock to a deadline no miss meets, or reads a message no seat holds. |
| E18 | In every world, an answer on a case's state whose payload fits the seat role's shape there, and a direct send, moves the case exactly when the query listed it for that seat before the call: a state debt of the seat (`Engine::seat_debts`) with the payload's variant, or a send in `Engine::message_moves`. A call moves the case when it commits a step, a bound limit or a bound resolution for it, so `BOUND_REACHED` with entries counts and `BOUND_REACHED` with none does not. `Engine::admission` on the same candidate before the call moves exactly then too, and when both refuse they give the same code, except for a seat whose role has no shape there, whose code depends on the payload. A call whose batch carries a due miss is skipped, as in E16. The blind world must reach a listed send that moves, a send its locked bound refuses, and a variant the rest of its step refuses. | A query restates who may move and drifts from submission: a send a locked bound refuses keeps a stranded case "live" (R3 F6), or a variant no payload can satisfy beside the step's other answer need is listed (R3 F7), or a first bound hit is left out. |
| E19 | In every world, at every reached state and on every non-due-miss transition, a state debt has `waiting: true` for role `r` iff no non-seat move (pending observed check, open child on an outgoing final or child-need step, or open receipt deadline for another role) can advance the case (except a pending bound, which blocks outgoing steps and waits on its owner). In particular, a two-mover state with no non-seat mover marks every role that can move it `waiting: true`. Seat debts agree with case debts on `waiting`, and every open answer-ack receipt debt has `waiting: true`. The base world must reach a two-mover state where two distinct roles both hold `waiting: true`, and the blind world must reach a state where another role's direct send keeps `waiting: true`. | `telar show` marks an optional debt `waiting: true` while a check, child, or receipt clock can still move the case, or marks a two-mover state `waiting: false` for every role so nobody is woken. |
| E20 | In every world, after every call, a seat bound by a `field` or `ancestor` key owes a state debt on a case exactly when an oracle admits it. The oracle reads the case's data and walks its parents, independently of the engine's lineage. It admits when the case is not blind for the role, the field holds the key's value or the nearest case of the key's protocol (the case itself included) is the key's case, and the debt needs no seat label the seat lacks. The roster binds `lead` by ancestor `conv` in the ack world and by field `project` in the others, and `owner` by field `area` in the blind world. The ack world seats `lead` under the root `conv`, so its nested outcome, whose nearest `conv` is the escalated child, is not the lead's. The base and blind worlds seat `lead` by `project=alpha` and by `project=beta` (never matching). | A lead for one project owes on another project's outcome, or an area seat owes under a nested area, and replay agrees because it runs the same predicate. |
| E21 | In the blind world, whose spec carries rules, after every call the engine's current rules are those of the trail's last `rules-adopted` (or `{}` with none), and after a call that appends a `rules-adopted`, replay refuses the trail when that artifact is missing from the store or its content does not match its hash. The blind world is governed by a class `stewards` that only `cos` (bound by `all`) holds: `cos` adopts the other of two rule sets and `lead` is refused. | A rules change reaches the trail without the rules it names, or a restart reads other rules than the seats were given. |
| N1 | A JSON number is admitted exactly when its decimal value equals the canonical (RFC 8785) form of the double it denotes. | The engine checks one value and stores or hashes another (telar#45, F2). |
| N2 | Every finite double is admitted in canonical form, also with trailing zeros, and parses back to the same double. The same digits plus `…00000000000000000001` are refused. Every ±2^k and its two neighbours read back from their RFC 8785 text. | Valid numbers are refused, or near-miss numbers get in. |
| N3 | An admitted number written by `ExactJson::to_json_string`, and the canonical text that is hashed, both read back to the same decimal. | A trail or spec hash cannot be read back. |

## Run it

- `just test` runs both explorer worlds to depth 3 and the number properties, in under 2 s.
- `just formal` runs everything, with the explorer at depth 6 in release mode. The base world is 20,743 states, in about 14 s on 10 cores when run alone, and in 120 to 170 s on the shared Mac under the explore lock with `TELAR_EXPLORE_WORKERS=4`. The ack world, with `Send` and `Bind`, runs in about 5 s when run alone, plus two or three forged replays for each re-staged batch (E13). The blind world runs to depth 6 in about 7 s. E15's forged replays add about 2.5 s to each of the ack and blind worlds. All three run together in about 20 s.
- `just formal-mutants` applies each patch in `mutants/`, runs `just formal`'s tests, and reverts the patch. It runs every patch and prints one line per patch: caught or missed, with its seconds. It fails when a patch survives that `mutants/expected-misses.tsv` does not list, or when a listed patch is caught now. `just formal-mutants e9a-due-miss-is-skipped e17-withheld-receipt-has-a-deadline` runs only the patches you name. All 43 patches take hours on the shared Mac.

### Expected misses

`mutants/expected-misses.tsv` lists each patch the checks miss today, one line per patch with three tab-separated fields: the patch, why it is missed, and where the fix is tracked. Add a line only for a miss you cannot fix in the same change. Delete it in the change that makes the patch caught; the recipe fails until you do.

Run `just formal` on every change to the covered files, and `just formal-mutants` after you change a check or when a patch stops applying.

## Read a failure

An engine failure prints the property, a detail, and the call sequence from the start, for example:

```
children end first violated: c-000001 ended while c-000002 is open
  open conv area=alpha; seat cos, owner, lead@alpha
  then Cos answers [("_tag", "Order"), ("project", "alpha")] on c-000001
  then cancel c-000001
```

Replay that sequence in a unit test, using `t5a_engine.rs` helpers such as `ans` and `seat`, before you change anything. Then decide which of these it is:

- **A real bug.** The sequence is something a caller can do and the property is a promise in [ADR 0024](../../../docs/adr/0024-replay-and-live-share-one-evidence-reducer.md) or [ADR 0027](../../../docs/adr/0027-a-case-closes-only-when-its-children-have-ended.md). Report it with the sequence. Do not weaken the property or shrink the depth to make it pass.
- **A modelling error.** The check assumed something the design does not promise, for example a new refusal code that is legitimately not atomic. Change the check only if an ADR or the User says the promise changed, and then add a seeded bug for the new form.

A number failure prints proptest's minimal input. Before you call it a reader bug, check the oracle against `serde_json_canonicalizer` on that input. Rust's `{}` and `{:e}` are not RFC 8785 on ties: 1678393890379304.25 prints as `…304.3`, while JCS and ECMAScript round to even and give `…304.2`. The oracle in `canonical()` uses Rust's precision formatting, which rounds half to even on the exact value, and falls back to the shortest form when that does not parse back to the same double. At powers of two the rounding interval is lopsided: 2^-1017 rounds to `…044e-307`, which reads back as the double below, so RFC 8785 gives `…045e-307`. For the same reason, never write an f64 into JSON with Rust's own formatting.

## Scope

The explorer checks:

- the spec `crates/telar-core/tests/fixtures/guild-like.spec.json`, the same spec `t5a_engine.rs` uses. The base world adds two `conv` steps for `owner` in `parity_spec`: `waive` (`talking` to `closing`, an `any` of the `money` authorization and ended children) and `abandon` (`talking` to the final `closed`, with no children need), so E16 judges an authorization inside `any` and a final step with open children. They live in `explore.rs`, not in the fixture, so `t5a_engine.rs` is unchanged;
- one root `conv` case with area `alpha`, which sets the `exchanges` bound to 2;
- three seats: `cos` and `owner` bound to all cases, and `lead` scoped to `alpha`;
- these calls on every existing case: the answers in `ANSWERS` (every answer variant in the spec, `Hold` and `Abort` from each role), `cancel_case`, and the owner going away or coming back;
- every call sequence up to depth 6, with nested `outcome` and `conv` children, bound debts while talking and while closing, cascades, and delegation while the owner is away.

The ack world is the same spec with `ask-ops` sending a message with a `read` ack and `ask-money` one with an `answer` ack. Both have `within: 10` and the policy `redeliver`, then `open` a `missed` case for `cos` under the nearest open case of the message's path, or under the message's case when every case on it has ended. The `outcome` protocol also moves from `ordered` to `winding` when all its `conv` children are `closing`, and `winding` ends on `OutcomeResult` from `lead`. Until the clock passes 110, the send gate denies an odd-numbered step message to the late-bound seat. It denies a message a seat sent directly, except to the late-bound seat after 110. It allows the rest. A direct message therefore stays `Withheld` until the late seat binds after 110, which opens its receipt, and a step message withheld from the late seat is delivered by its redelivery. In the base world the gate denies a direct message, and an odd-numbered early message to every seat. Its calls are:

- a small set of answers (`AskOps`, `AskMoney`, `Close`, `reason` from `cos`, `UserReply` from `owner`), `Order` on the root case and on the first nested `conv`, `Escalate` on the first `outcome` case, and `cancel_case` on the root case only;
- for each message, a `read` and an ack from `owner`, an ack from `cos` (the wrong role), and once the late seat is bound an ack from it;
- before any message exists, `Send`: `cos` sends `ask-brief` to `owner` on the root case. Once that message and one more exist, `Bind`: a second `owner` seat binds and catches up;
- while an ack is open, `Tick` (move the clock to one ms before, exactly at or one ms after `Engine::next_deadline`, then `advance_clock`) and `Wait` (move the clock one ms past it and call nothing, so the next call carries the due misses as its prefix).

The blind world adds a fourth seat, `owner` bound to the root case, and sets `conv`'s `roleViews` to `owner: blind`. For E18 it also adds two `conv` steps from `talking` in `moves_spec`: `nudge`, back to `talking` on an `ask-brief` from `cos` under the `exchanges` bound, and `conjoined`, to `closing` on two `cos` answer needs, one for `Left` and one for `Right`. Its calls are `AskOps`, `Order` and `Escalate`, `UserReply` and `Close` from both owner seats, `Hold`, `Left` and `Right` from `cos`, `Send`, a rules adoption by `owner` and by `lead`, and `cancel_case` on the root case.

The owner toggle, the other answers and nested cancels are left out of the ack world to bound it. With the base world's answers, the owner toggle and nested cancels added, the same world is 44,000 states and 20 s.

`assert_reached` fails the run if the search never reaches one of the situations in `REACHED`, so a change that makes the search vacuous fails too. The state key includes the bounds held so far, read from the trail, because the lock is not visible through the public API. Bound counts are not in the key. In this spec the case data tells bounded paths apart, but a new fixture may not.

It does not check:

- `send_message` beyond the ack world's one `Send`, `observe_check` (the spec has no checks), `record_extension_observation`, a second root case, binding seats mid-run beyond the ack world's one `Bind`, closing seats, other specs, or sequences longer than 6;
- a batch that opens two cases outside a re-staged miss batch, because the explored spec never does. `open_rule_versions.rs` checks such a batch with mixed markers on both replay paths. Inside a re-staged batch the entry comparison also refuses it. E15 also skips the base world, whose opens are the same protocols the ack world opens;
- a forged ack trail, for example a `message-acked` with another role: `tampered_message_acked_role_fails_replay` covers it, and no seeded bug does;
- the SQLite store (`telar-store`) or a crash part-way through an append, because the explorer uses `telar_store::memory::MemoryTrailStore`;
- the "state changed without an append" half of E3. Only `Engine::commit_batch` writes the live table, so no plausible seeded bug produces it. The append half of E3 is seeded.

The number properties check the reader for texts up to 24 integer digits, 24 fraction digits and 3 exponent digits. They also check every finite f64 bit pattern that the seed samples.

## Coverage and sync

Last confirmed at telar commit `1483c49`: these checks describe this code as it is at that commit.

| Check | Code it covers |
|---|---|
| E1–E6 | `crates/telar-core/src/case/lib/engine.rs` (`begin_batch`, `stage`, `commit_batch`, `stage_cascading_cancel`, `collect_cancel_order`, `close_case_and_notify`, `advance_ready_steps`, `cancel_case`, `set_role_availability`), `engine_ops.rs` (`run_submit_answer`, `handle_pending_bound_answer`, `check_step_bound`), `mod.rs` (`WorldReducer`, `apply_entry_to_table`, `verify_table_batch_complete`, `apply_case_closed`, `apply_case_cancelled`, `replay_from_store`, `check_and_verify_batches`), `reducer.rs`, `steps.rs`, `queries.rs`, `effects.rs`; `crates/telar-core/src/trail/lib/` (`StoredEntry::check`, the fact codec) |
| E7 | `crates/telar-core/src/case/lib/computed.rs` (`select_step`, `recorded_answers`, `RecordedPlugins`), `steps.rs` (`verify_step_decision`), `mod.rs` (`verify_no_step_left`, `apply_check_observed`, `replay_from_store_with`), `engine.rs` (`stage_stays`) |
| E8 | `delivery.rs` (`build_message_send_input`, `checked_hook_verdict`, `queue_seat_bound_deliveries`), `engine.rs` (`drain_pending_deliveries`, `decide_and_stage_hook`), `reducer.rs` (`apply_message_recorded`, `open_rules`), `acks.rs` (`RecordedSendGate`) |
| E9 | `crates/telar-core/src/case/lib/acks.rs` (`due_action`, `ack_deadline`, `due_misses`, `apply_ack_missed`, `open_batch`, `open_clock_batch`, `restage_batch`), `delivery.rs` (`RecordedMessage`), `engine.rs` (`advance_clock`) |
| E10 | `acks.rs` (`stage_record_read`, `admit_message_ack`, `stage_message_ack`), `delivery.rs` (`apply_delivery_fact`, `queue_message_deliveries`), `engine_ops.rs` (`check_receipt_case_and_seat`, `run_submit_answer`), `engine.rs` (`record_read`) |
| E11 | `queries.rs` (`ack_debt`, `compute_ack_debts`) |
| E12 | `mod.rs` (`touched_cases`, `apply_entry_to_table`), `engine.rs` (`find_next_step`, `stage_stays`) |
| E13 | `acks.rs` (`restage_error`, `written`, `restage_batch`, `stage_recorded_input`), `engine.rs` (`NextCounters`), `mod.rs` (`replay_entries`) |
| E14 | `crates/telar-core/src/seat/lib/mod.rs` (`binding_admits`, `seat_eligible_for_case`, `compute_seat_view`), `reducer.rs` (`open_rules`, `blind_roles`), `mod.rs` (`CaseRecord::seating`), `crates/telar-core/src/protocol/lib/spec.rs` (`CasesSpec::effective_role_view`) |
| E15 | `crates/telar-core/src/case/lib/rule_version.rs` (`RuleVersion::markers`, `writers`, `read`, `batch_version`), `reducer.rs` (`open_rules`), `engine.rs` (`opened_fact`), `mod.rs` (`replay_entries`) |
| E16 | `admission.rs` (`admit_seated`, `admit_answer`), `queries.rs` (`compute_state_debts`, `compute_ack_debts`, `compute_seat_debts`), `engine_ops.rs` (`step_authorization`, `verify_answer_step_needs`), `steps.rs` (`eval_step_needs`, `eval_answer_need`, `eval_auth_need`, `closes_over_open_children`), `computed.rs` (`possible_computed`), `effects.rs` (`authorize_seat`), `crates/telar-core/src/protocol/lib/spec.rs` (`ClassDecl::role_authority`, `AuthorizationTarget::resolve_class`, `StepSpec::authorization`) |
| E18 | `admission.rs` (`admit_seated`, `admit_unseated`, `admit_answer`, `admit_message`, `debt_takes`), `engine_ops.rs` (`answer_debts`, `variant_step`, `check_seat_label`, `bound_outcome`, `check_step_bound`, `step_authorization`, `verify_answer_step_needs`, `direct_message_step`), `queries.rs` (`compute_state_debts`, `compute_answer_needs`, `compute_message_moves`), `steps.rs` (`select_message_step`), `crates/telar-core/src/protocol/lib/spec.rs` (`AdmittedRoleAnswerShape::resolve_variant`) |
| E19 | `queries.rs` (`case_waits_on`, `other_role_can_move`, `other_role_answer_moves`, `other_role_message_moves`, `check_can_move`, `child_can_move`, `needs_open_child`, `clock_can_move`, `ack_debt`, `compute_state_debts`) |
| E21 | `adoption.rs` (`RulesState`, `replay_adoption`, `replay_rules_adopted`), `engine.rs` (`Engine::new`, `adopt_spec`, `append_adoption`), `crates/telar-core/src/trail/lib/rules.rs` (`StoredRulesArtifact::check`) |
| E17 | `queries.rs` (`compute_open_receipts`, `open_receipt`), `acks.rs` (`ack_deadline`), `engine.rs` (`open_receipts`, `next_deadline`) |
| N1–N3 | `crates/telar-core/src/protocol/lib/jcs.rs` (`Cursor::parse_number`, `build_json_number`, `round_trips_canonical`, `JsonNumber::parse`, `ExactJson::to_json_string`, `ExactJson::to_value`, `canonicalize_json`) |

To see whether the checks need another look, list the commits that changed covered code since the sync commit:

```
git log --oneline 1483c49..HEAD -- crates/telar-core/src/case crates/telar-core/src/trail crates/telar-core/src/protocol/lib/jcs.rs crates/telar-core/src/protocol/lib/spec.rs crates/telar-core/tests/fixtures/guild-like.spec.json
```

For each commit listed:

1. Run `just formal` and `just formal-mutants`.
2. If a patch no longer applies, the code it breaks has moved. Write the same bug against the new code. Each patch is a plain `git diff` with `expect:` and `bug:` lines above it.
3. If the change adds a call, an answer variant or a protocol shape, add it to `ANSWERS`, `ops` or the fixture spec. Add a `REACHED` label if it creates a situation the search must reach.
4. Once both commands pass and the checks describe the code at the new commit, replace `1483c49` above with that commit. Move it only then.

For a change that moved the checks out of line without rechecking them, use `/maintain-formal-verification-skill`.

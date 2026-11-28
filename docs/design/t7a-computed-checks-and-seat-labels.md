# T7a Design: Computed Checks, Seat Labels and std Judgment (`telar`)

## Ticket

**T7a: A judgment runs in the engine as a protocol, with its policy in std and replaceable from user land.**

A judgment is a closed question answered by a ladder of seats ([telar ADR 0011](../adr/0011-the-core-knows-three-kinds-of-need.md), [telar-guild ADR 0018](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0018-every-need-is-a-check-a-judgment-or-an-authorization.md)). Running it needs four things the engine lacks:

1. **Computed checks.** A ladder stops when a confidence reaches a threshold. That is a comparison, and comparisons are named checks ([ADR 0010](../adr/0010-the-spec-is-data-with-no-expression-language.md)). Today every check is observed from the world. A computed check is evaluated by a registered function over the step's arguments.
2. **Seat labels.** Each rung of a ladder is a seat, not a role. The cheap classifier and the strong model can hold seats of the same role. The engine must refuse a rung's answer from a seat that does not sit on that rung, and authority comes from the seat ([ADR 0022](../adr/0022-authority-comes-from-the-seat-never-from-the-payload.md)).
3. **`$seat` in effects.** Each answer fact must hold the seat that gave it.
4. **Digest fields.** Each answer fact must hold the hash of the judgment's input.

Blocks telar-guild T7, and through it T6 (story 42) and T8. Depends on nothing beyond `main`. Can run in parallel with T6a and T8a. Its schema PR lands after T8a's.

Acceptance criteria:

- [ ] A step whose needs are an answer plus a computed check advances only when the check holds, live and on replay, and replay recomputes std checks.
- [ ] A computed check filled by a stdio plugin is recorded and replays without the plugin.
- [ ] An answer need with `seatLabel` refuses a seat without that label (`WRONG_SEAT_LABEL`), and the debt is shown only to seats with it.
- [ ] `record-data` with `$seat.id` stores the answering seat and `$cause.fact` the answer fact's id, and replay recomputes both from the causal answer.
- [ ] A deciding state with no holding exit fails the batch with `NO_DECISION`, and with two with `AMBIGUOUS_STEP`.
- [ ] A `digestOf` field holds the SHA-256 of the RFC 8785 form of its source field after every write to the source.
- [ ] The std judgment contract and its vectors are published, and telar's own scenarios run a ladder that climbs and one that stops at the first rung.

## 1. Goal and Binding Decisions

- std is user land and compiles against the core's public surface only ([ADR 0012](../adr/0012-std-is-user-land-and-that-is-checked.md)). std's evaluators register at the runner boundary, as the Brief validator does ([ADR 0026](../adr/0026-the-core-validates-values-through-a-seam-std-fills.md)). `telar-core` never names them.
- A plugin that needs more than the core gives is a missing core point. Majority and score policies are user land: guild fills them through the stdio hook ([ADR 0023](../adr/0023-an-installation-extends-a-scenario-run-through-a-stdio-hook.md)). They use the same contract as std's ladder.
- Replay and live share one evidence reducer ([ADR 0024](../adr/0024-replay-and-live-share-one-evidence-reducer.md)).
- Two choices here are new spec concepts and get telar ADRs with their PRs: computed checks (PR 1), and seat labels as a source of authority (PR 3).

## 2. Data Shapes

Spec additions, all optional:

```jsonc
// checks[id]: a computed check names its evaluator
"checks": { "std.ladder": { "input": "ladder-args", "evaluator": "telar.std/ladder/1" },
            "guild.majority": { "input": "majority-args", "evaluator": "guild.majority" } }

// needDecl kind "check" is unchanged: { "kind": "check", "check": "std.ladder", "args": { ... } }

// needDecl kind "answer": optional seat label
{ "kind": "answer", "roles": ["lead"], "shape": "size-answer", "seatLabel": { "key": "rung", "values": ["cheap"] } }  // a seat with any listed value pays

// argValue: two more sources, legal only in effects of a step with an answer need
{ "$seat": "id" }   // or "role"
{ "$cause": "fact" } // the id of the causal answer fact: unique in the trail, so it names one occurrence

// engineManagedFields[f]: a digest of another field
{ "inputHash": { "digestOf": "input", "allowFromParentEffect": false } }

// roles[r]: the label values a seat of this role may carry
"roles": { "lead": { "view": "...", "seatLabels": { "rung": ["cheap", "strong"] } } }
```

Scenario addition: `bind-seat` gains optional `labels: { "<key>": "<value>" }`, checked against `roles[role].seatLabels`.

Core types:

```rust
// telar-core::world
pub trait CheckEvaluator {
    fn evaluate(&mut self, id: &EvaluatorId, args: &DataMap) -> Result<Evaluation, EvaluatorError>;
}
pub struct Evaluation { holds: bool, evidence: Option<NonEmptyString> }
pub enum EvaluatorId { Std(ValidatorId), Plugin(NamespacedId) } // decided once at admission

// telar-core::protocol
pub enum CheckKind { Observed, Computed(EvaluatorId) }
pub struct SeatLabel { key: LabelKey, values: NonEmptySet<LabelValue> }   // all admitted in roles[r].seatLabels
pub enum ArgValue { Field(String), Answer(String), Literal(ExactJson), Seat(SeatField), Cause(CauseField) }
pub enum SeatField { Id, Role }
pub enum CauseField { Fact }
pub enum ManagedFieldSource { /* T8a variants */ DigestOf(FieldName) }

// telar-core::seat
pub struct SeatRecord { /* existing */ labels: BTreeMap<LabelKey, LabelValue> }

// telar-core::trail, on the existing fact
CheckObserved { case_id, check, args, ok, hint, method: CheckMethod }
pub enum CheckMethod { Observed, Computed { evaluator: EvaluatorId } }
```

Rules:

- A world event for a `Computed` check is refused (`COMPUTED_CHECK_NOT_OBSERVABLE`). An `Observed` check is never evaluated. Admission decides the kind once.
- After each batch, `advance_ready_steps` evaluates the computed checks of every step whose other needs hold. If two steps from one state can fire, the batch fails with `AMBIGUOUS_STEP`. The engine stages one `CheckObserved { method: Computed }` for each check of the step it takes.
- Replay: a `Std` check is evaluated again and must give the same `holds`. A `Plugin` check is trusted from the trail when the case listens for its recorded arguments. A fact for other arguments is not listened for, so the step it would justify fails as `UnjustifiedTransition`.
- One function, `select_step`, picks the next step live and checks at the end of each batch, at commit and on replay, that no step was left. At that check a `Std` check is evaluated again, a `Plugin` check with no recorded fact counts as not held, and a case that entered a deciding state in the batch must have taken an exit unless one is blocked. Each evaluator is called once per argument set in a batch, and a check a step names twice is recorded once.
- The admission order of answers gains one refusal after `WRONG_ROLE`: `WRONG_SEAT_LABEL`.
- `$seat` and `$cause` resolve from the batch's causal `AnswerRecorded`. Admission refuses either in a step with no answer need.
- Check arguments stay `$field` and `$literal`: preflight still refuses `$answer` in a check (`need.check.answer-arg`), and so are `$seat` and `$cause`. An answer step's computed checks are evaluated at submission, on the case data before the answer; a check that does not hold refuses the answer with `UNSATISFIED_NEED`.
- **Deciding states.** Admission marks a non-final state as deciding when it has at least one exit and every exit has only computed checks as needs. A non-final state with no exit is a sink, not a deciding state, and entering it never fails. After a batch that enters a deciding state, exactly one of its steps must hold: none fails the batch with `NO_DECISION`, two with `AMBIGUOUS_STEP`. Either way nothing is recorded, so the answer that led there is refused and its debt stays open.
- `digestOf` is recomputed by the engine after every `case-data-recorded` on its source field and on open. Replay recomputes it the same way.

### std judgment contract (`telar-std::judgment`, published in `docs/design/std-judgment.md`)

The engine runs a judgment as an ordinary protocol, generated from a question and a policy. telar owns its shape. Installations generate it in their own builder and prove it equal to the published vectors.

| Element | Contract |
|---|---|
| Case data | `question` (id), `questionVersion` (64-hex), `outcomes` (ids), `input` (the `TypeSchema` the installation declares for the question, admitted at open), `subject` (optional string the opener sets for its `children.where`), `inputHash` (`digestOf: input`), `answers` (array of `JudgmentAnswerRecord`), `lastRationale` (string, set by each rung's answer), `settled` (outcome id, optional), `settledRungIndex` (integer, optional) |
| Judgment kind | The seam for answer kinds. A kind declares its answer shape (any declared schema with `cost: number ≥ 0` and `rationale: string`), its `outcomes` (non-empty ids, one final state each) and its `record`: the flat list of answer fields copied into `JudgmentAnswerRecord` with `$answer.<field>`. std's kind is `choice` |
| `choice` answer shape | `{ option: enum(options), probability: number 0..1, cost: number ≥ 0, rationale: <rationale schema>, evidence?: [ref] }`. `evidence` is required when the question says so. Its outcomes are its options, its `record` is `[option, probability]` |
| Rationale schema | A parameter of the generator, any string `TypeSchema`. The vectors use `{ "kind": "string", "nonEmpty": true }`; an installation may annotate it (T6a) |
| `JudgmentAnswerRecord` | A flat struct: `{ question, questionVersion, inputHash, seat, rung, cost }` plus the kind's `record` fields, built by one `record-data` `valueMap` of `$field`, `$seat.id`, `$literal(rung)` and `$answer.<field>` entries. For `choice` it adds `option` and `probability`. No nested map is needed, so the existing `RecordDataSource::ValueMap` emits it |
| States | `asking-k` and `deciding-k` (a deciding state) for each rung `k`, and one final state per outcome, `settled-<outcome>` |
| Steps | `asking-k → deciding-k`: answer from the rung's role with `seatLabel { key: "rung", values: [<rung>] }` at every rung, the last included, then append to `answers` and set `lastRationale`. `deciding-k → settled-o`: computed check `policy(answers, params, expect: settled o)`, then set `settled` and `settledRungIndex = k`, then the question's own effects for `o` if any (for example a message to the writer). `deciding-k → asking-(k+1)`: computed check `policy(..., expect: continue)` |
| Policy contract | An evaluator takes `{ answers, params, rung, rungCount, expect }` and holds iff the policy's decision equals `expect`. At the last rung every policy must settle; if it does not, the engine fails the batch with `NO_DECISION` |
| std evaluators | `telar.std/ladder/1` (params: thresholds per rung. It settles on the last answer's option when its probability is at or above the rung's threshold, and always at the last rung) and `telar.std/compare/1` (`{ left, op: eq \| ne \| lt \| le \| gt \| ge, right }`) |

Exactly one `deciding-k` step holds for any input, because the policy decides one thing. An evaluator that breaks this fails the batch with `AMBIGUOUS_STEP` or `NO_DECISION`.

**Vectors** (`examples/std-judgment-vectors.json`, PR 4). Each entry holds the generator's input as data (question, input `TypeSchema`, rationale `TypeSchema`, kind, policy with its evaluator id) and the expected protocol JCS and hash. All use only PR 1–3 features and plain string schemas:

| Fixture | Kind | Input `TypeSchema` | Rungs | Evaluator | In telar |
|---|---|---|---|---|---|
| `choice-struct-3` | `choice`, options `yes`, `no` | struct `{ title: string, lines: integer }` | 3, the second and third of one role | `telar.std/ladder/1` | runs with replay |
| `choice-string-1` | `choice`, options `one`, `split` | string | 1 | `telar.std/ladder/1` | runs with replay |
| `kind-score-3` | a non-choice kind: answer `{ score: integer, cost, rationale }`, outcomes `agreed`, `decided`, record `[score]` | string | 3 | `guild.score` (a plugin point) | data only: its JCS hashes to the recorded hash and its spec is admitted, with the evaluator reported as an unfilled plugin point. It never runs in telar |

So T7a PR 4 proves alone, with no installation present. An installation proves its generator on the `choice` fixtures with the vector's own rationale schema, and on `kind-score-3`, evaluator id included, once it has a score kind; it runs that kind's settlement in its own scenarios with its plugin.

## 3. Module Map

| Module | Change |
|---|---|
| `telar-core::protocol` | `CheckKind`, `EvaluatorId`, `SeatLabel`, `ArgValue::Seat`, `DigestOf`, `roles[r].seatLabels`; admission checks |
| `telar-core::world` | `CheckEvaluator` trait, `NoEvaluators` default |
| `telar-core::seat` | `labels` on `SeatRecord`; the debt projection and the answer admission share the one label check |
| `telar-core::case` | Computed evaluation in `advance_ready_steps`, `AMBIGUOUS_STEP`, `$seat` resolution, `digestOf` recompute, replay rules |
| `telar-std::judgment` (new) | `LadderEvaluator`, `CompareEvaluator`, `register_evaluators` |
| `telar-scenario`, `telar-cli` | Evaluator registry (std plus stdio fills `check:<ns>.<name>`), `bind-seat.labels` |
| `docs/design/std-judgment.md`, `examples/std-judgment-vectors.json` | The contract and the three vector fixtures of §2 → expected protocol JCS and hash |

## 4. Boundaries

| Boundary | Single source of truth | Single decode path | Conformance test |
|---|---|---|---|
| Spec JSON | `telar.spec.v1.schema.json` | The existing admission path. Admission decides `CheckKind` once | Negatives: evaluator id not registered → `UNSUPPORTED` at preflight; `$seat` without an answer need; `seatLabel` value not in `roles[r].seatLabels`; `digestOf` naming an undeclared field |
| Evaluator arguments | The check's `input` `TypeSchema` | Arguments are resolved and then validated against `input` before the evaluator runs. An evaluator receives only validated data | A malformed argument fails with `INVALID_CHECK_ARGS` before evaluation |
| stdio fill `check:<ns>.<name>` | `telar.stdio.v1.schema.json` (T4a), with `fills` extended to `check:` points | T4a's call/answer path. The answer `value` decodes as `{ holds: bool, evidence?: string }` | A plugin answering a non-boolean `holds` fails the run loudly |
| Judgment protocol shape | `docs/design/std-judgment.md` plus `examples/std-judgment-vectors.json` | Each installation's generator | telar runs the choice vector specs in its own scenarios and checks the score vector as data; guild compares its generator to the vectors (telar-guild T7 PR 1) |

## 5. Invariants as Types

| Type | Invariant | Failure it rules out |
|---|---|---|
| `CheckKind` | Decided once at admission. `Computed` carries an `EvaluatorId` that is registered or reported unsupported | A comparison faked by a world event, or a world check evaluated in-process |
| `CheckMethod::Computed { evaluator }` | The evaluator that computed the check | A replay accepting a computed answer from an evaluator the spec does not name |
| `SeatLabel` | Key and value admitted in `roles[r].seatLabels`. `ValidatedSeatBinding::new` checks the seat's labels the same way | A rung answered by a seat that does not sit on it, or a label typo that matches nothing |
| `ArgValue::Seat`, `ArgValue::Cause` | Admitted only in effects of a step with an answer need | A `$seat` or `$cause` that resolves to nothing |
| Deciding state (admission) | Exactly one exit holds after it is entered, or the batch fails | A judgment stranded when no policy outcome holds |
| `ManagedFieldSource::DigestOf` | The engine is its only writer. It is never in `openData` and never `allowFromParentEffect` | A caller choosing the input hash |

Threat model: these types guard against honest mistakes in an installation's spec and code. A plugin that lies about `holds` is trusted the way T4a trusts plugin answers.

## 6. Cross-Repo Contracts

| Contract | Owner | Consumer |
|---|---|---|
| Spec additions above and `bind-seat.labels` | telar (this ticket) | telar-guild T7 PR 1 (lowering, builder) |
| std judgment contract and `std-judgment-vectors.json` | telar (this ticket) | telar-guild `judgmentProtocol` generator |
| stdio `check:<ns>.<name>` fill and its answer value | telar (this ticket) | telar-guild plugin (`guild.majority`, `guild.score`) |

## 7. Size Plan

About 3,050 changed lines in 4 PRs. Each builds and proves alone on the PRs before it. Generated files: none. The vectors are hand-checked fixtures, about 200 lines in PR 4.

| PR | Scope | Est. lines | Proof |
|---|---|---:|---|
| 1 | Schema: `checks[id].evaluator`, `seatLabel` with `values`, `$seat`, `digestOf`, `roles[r].seatLabels`; decoding and admission; preflight reports `UNSUPPORTED` for every computed check and `$seat` until PR 2 and PR 3 | ~650 | Admission positives and negatives; T2 vectors unchanged |
| 2 | `CheckEvaluator`, computed evaluation, deciding states with `AMBIGUOUS_STEP` and `NO_DECISION`, `CheckMethod` on `CheckObserved`, store round-trip, replay recompute; `telar-std::judgment` `compare` and `ladder`; runner registry; preflight enables computed checks | ~950 | Engine tests: a compare-gated step, ambiguity refused, std replay recompute, tampered `ok` fails replay |
| 3 | Seat labels (bind, projection, `WRONG_SEAT_LABEL`), `$seat`, `$cause`, `digestOf`; stdio `check:` fills in `telar-scenario` | ~850 | Refusal-order test with the label; plugin-filled check replays without the plugin; digest recomputed after `set` |
| 4 | `std-judgment.md` with the kind seam, vectors, scenario suite: 3-rung ladder climbing to the last rung, 3-rung ladder stopping at rung 0, 1-rung ladder; the data-only `kind-score-3` hash and admission check | ~600 | `telar scenario run` on the vector specs with replay |

## 8. First Failing Tests

1. `computed_check_gates_step_and_replays` (PR 2).
2. `world_event_for_computed_check_is_refused` (PR 2).
3. `two_steps_holding_is_ambiguous`, `no_step_holding_in_deciding_state_is_no_decision` and `entering_a_sink_state_does_not_fail` (PR 2).
4. `rung_answer_from_unlabelled_seat_is_wrong_seat_label` and `label_set_admits_any_listed_value` (PR 3).
5. `plugin_check_replays_without_plugin_and_rejects_changed_args` and `cause_fact_differs_for_two_equal_answers` (PR 3).
6. `ladder_stops_at_first_confident_rung` (PR 4).

## 9. Out of Scope

- Calibration, overrides and accuracy. They are queries and cases in the installation (telar-guild T7).
- A Rust `examples/score` outside the workspace ([ADR 0012](../adr/0012-std-is-user-land-and-that-is-checked.md)). guild's score kind is user land through stdio. The Rust example stays for later.
- Thresholds that change without a new spec version. A threshold is behavior, so it is in the cases part.

## 10. Binding Builder Requirements

From design review round 2. Each is binding and proved by its named test.

| Requirement | Test |
|---|---|
| A deciding state has at least one exit and only computed-only exits. A non-final sink that an incremental protocol proof enters does not fail with `NO_DECISION` | `entering_a_sink_state_does_not_fail`, beside `no_step_holding_in_deciding_state_is_no_decision` (PR 2) |
| A kind's `record` entries may not name an engine-supplied field (`question`, `questionVersion`, `inputHash`, `seat`, `rung`, `cost`); the generator boundary refuses the kind | `judgment_kind_record_rejects_reserved_field_collision` (PR 4) |

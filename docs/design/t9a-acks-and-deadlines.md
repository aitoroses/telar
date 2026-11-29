# T9a Design: Acks, Deadlines and Miss Policies (`telar`)

## Ticket

**T9a: Each message kind declares its ack, a deadline and a miss policy. Read, acked and missed are facts.**

Each message kind or protocol declares its ack: none, read, an answer of std's `Ack` shape, or a shape of its own. It also declares a deadline (`within`) and a policy for a miss (`onMiss`). Sent, delivered, read and acked are facts. std's default miss policy wakes the seat once more, then opens a case for the responsible role ([telar-guild ADR 0031](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0031-each-message-kind-declares-its-ack.md)). T6a gives `message-recorded` (sent) and `message-delivered`. This ticket adds the rest.

Blocks telar-guild T9. Depends on T6a PR 4 (delivery facts).

Acceptance criteria:

- [ ] `messageDecl.ack` accepts `none`, `read` and `answer` with `within` and `onMiss`. `protocol.acks` overrides it per message kind.
- [ ] A `read` host input records `message-read`. An `answer` to a message records `message-acked`.
- [ ] When the clock passes a deadline with the ack unmet, the engine records `ack-missed` for that attempt exactly once and runs that attempt's action.
- [ ] `redeliver` delivers again through the send gate. `open` opens a case with origin `ack-missed`.
- [ ] Seats carry opaque labels from `bind-seat`, so read and ack times can be grouped by any label the installation sets.
- [ ] All of it replays from the trail alone.

## 1. Goal and Binding Decisions

- A deadline is data, and so is a miss policy: a list of actions, one per attempt. There is no expression language ([ADR 0010](../adr/0010-the-spec-is-data-with-no-expression-language.md)). std's default is a published shape that installations build. It is not engine behavior, so it can be replaced ([ADR 0012](../adr/0012-std-is-user-land-and-that-is-checked.md)).
- The core knows no runtime. "Read" is reported by whoever runs the seat, as a trusted host input like `bind-seat` ([ADR 0006](../adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md)).
- An ack debt is a debt with a message as its subject. The state debt keeps its rule of one shape per state and role ([ADR 0022](../adr/0022-authority-comes-from-the-seat-never-from-the-payload.md)). An ack debt is a second, separate subject, so that rule is unchanged.
- Debts with a message as their subject, and deadlines evaluated on the clock, get a telar ADR with PR 2.

## 2. Data Shapes

Spec (`telar.spec.v1.schema.json`):

```jsonc
// messageDecl.ack, widening T5a's { kind: "none" }
{ "kind": "none" }
{ "kind": "read",   "within": 14400000, "onMiss": [ { "kind": "redeliver" },
    { "kind": "open", "protocol": "missed-ack", "forRole": "chief-of-staff",
      "dataMap": { "message": { "$message": "id" }, "messageKind": { "$message": "kind" }, "toRole": { "$message": "toRole" } } } ] }
{ "kind": "answer", "shape": "ack",     "within": 3600000,  "onMiss": [ ... ] }   // "ack" is built in, or any declared schema

// protocol.acks: overrides messageDecl.ack for messages emitted on this protocol's cases
"acks": { "ask-brief": { "kind": "read", "within": 7200000, "onMiss": [ ... ] } }
```

The built-in `ack` shape, published like `bound-resolution`, with `examples/std-ack-parity.json`:
`{ "_tag": "Understood" } | { "_tag": "WillDo" } | { "_tag": "Cannot", "reason": "<non-empty>" }`.

Scenario (`telar.scenario.v1.schema.json`):

```jsonc
{ "kind": "read", "seat": "$lead", "message": "$m1" }                 // trusted host input
{ "kind": "answer", "case": "$c", "seat": "$lead", "message": "$m1", "payload": { "_tag": "Understood" } }
{ "kind": "bind-seat", "binding": "scope", "role": "lead", "scope": "alpha", "as": "$lead",
  "labels": { "model": "m-1", "account": "a-1" } }                     // labels: from T7a, opaque here
// step.bind gains a message binding, which names the index-th message recorded in the step (default -1), optionally on one case:
{ "bind": { "m1": { "kind": "message", "messageKind": "ask-brief", "case": "$c", "index": -1 } } }
// expect.debts[c][role] holds one debt, or an array when the role owes a state debt and an ack debt.
// An ack debt names its message. Its shape is "ack" (or the declared schema), and it has no "variants":
{ "message": "$m1", "shape": "ack" }
```

Core types:

```rust
// telar-core::protocol
pub enum AckDecl {
    None,
    Read   { within: DurationMs, on_miss: MissPolicy },
    Answer { shape: SchemaName, within: DurationMs, on_miss: MissPolicy },
}
pub struct DurationMs(NonZeroU64);
pub struct MissPolicy(NonEmptyVec<MissAction>);   // action k runs on miss k; more misses than actions run nothing
pub enum MissAction {
    Redeliver,
    Open { protocol: ProtocolName, for_role: RoleName, data_map: BTreeMap<String, MissArg> },
}
pub enum MissArg { Message(MessageField), Literal(ExactJson) }   // wire: { "$message": "id" | "kind" | "toRole" | "case" } or { "$literal": v }
pub enum MessageField { Id, Kind, ToRole, Case }
pub fn effective_ack(spec: &CasesSpec, protocol: &ProtocolName, kind: &MessageKindName) -> &AckDecl; // acks > messageDecl > None

// telar-core::case
pub enum DebtSubject { State, Message(FactId) }
pub struct OpenDebt { /* existing */ subject: DebtSubject }

// telar-core::trail, new facts (case_id = the message's case)
MessageRead  { case_id, message: FactId, seat_id }
MessageAcked { case_id, message: FactId, seat_id, role, payload }
AckMissed    { case_id, message: FactId, attempt: Attempt, action: MissActionKind }
ClockAdvanced { at_ms }   // recorded for every clock input, in its own batch with the misses it makes due
// CaseOpened.origin gains AckMissed { message: FactId, attempt: Attempt }
```

Rules:

- **When an ack is met.** `read`: a `message-read` from a seat that has a `message-delivered` for that message. `answer`: a `message-acked` from such a seat whose payload passes the shape. A `read` or an ack from a seat with no delivery, including one whose delivery was withheld, is refused with `MESSAGE_NOT_DELIVERED` and recorded nowhere. `Cannot` meets the ack. What returns to the sender is an open question in telar-guild T9.
- **Deadline.** Attempt 1 runs from the `message-recorded` time. Attempt k+1 runs from the `ack-missed` of attempt k that redelivered. A message with no eligible seat still has a deadline, so a role nobody holds is seen.
- **Evaluation.** A `clock` input records `clock-advanced { at_ms }`. At the start of that batch, and of every other batch, before its input applies, the engine finds unmet acks whose deadline is strictly before the batch time, in `(case_id, message)` order. For each, it stages `ack-missed` for the next attempt and that attempt's mandatory effect: for `redeliver`, a `message-delivered` or `message-withheld` per eligible seat with the new attempt; for `open`, the `case-opened` with `origin: AckMissed`. An attempt beyond the policy's length stages nothing.
- **Exactly once, and never skipped.** `(message, attempt)` is unique in the trail. The live engine checks the recorded set before staging. Replay recomputes, at each batch's time, the misses due by then, and refuses a duplicate, an `ack-missed` whose `at_ms` is not after its deadline, one for an ack already met, a due miss the batch omits (`MISSING_DUE_MISS`), and an `ack-missed` without its mandatory effect (`MISSING_MISS_EFFECT`).
- **Redeliver** delivers to each eligible seat through T6a's gate, with `attempt = k + 1`. **Open** opens a case at its start with `origin: AckMissed`, `forRole`, and `dataMap` resolved from the message. It is admitted like a child effect: only `openData` and fields marked `allowFromParentEffect`. Admission refuses a `dataMap` key outside the target's `openData` and a required `openData` key the map leaves out. **A refused miss open is recorded and settles.** A due miss is part of every writer's batch, so a clock-driven effect never fails a writer. When the open is refused at run time (a predecessor that is not closed, a whole-struct validator, or any other open rule), the batch records `ack-miss-open-refused { case_id, message, attempt, code, problems }` in place of `case-opened`. The `ack-missed` for that attempt stands, and the host input proceeds. Replay re-stages the refusal through the same open function and compares it fact for fact (`due_miss_open_refused_by_predecessor_records_and_settles`, `due_miss_open_refused_by_validator_records_and_settles`, `a_tampered_or_dropped_miss_open_refusal_fails_both_replay_paths`). Admission does not promise that the open succeeds. Its `dataMap` checks are early errors for mistakes it can see. A `$literal`, `$message: "kind"` and `$message: "toRole"` have finite sources, the literal itself, the message kind and every declared role, and admission validates each one against the field schema. `$message: "id"` and `$message: "case"` are engine-generated ids (`f-` or `c-` and a counter of up to 20 digits, 22 characters at most). Admission accepts them only when the field resolves, through refs, to a string with no validator and no `maxLength` below 22. An enum, a literal, a number, a struct, a validator or a shorter `maxLength` cannot hold for every id, so admission refuses it (`open_miss_engine_id_aimed_at_a_field_it_cannot_always_fit_is_refused`). This id rule is a new-installation rule (`admit_acks.rs::verify_new_installation_acks`), the T8a pattern. A pinned artifact loaded for replay keeps the check it was admitted under, which validates `f-000001` and `c-000001`, so a trail written before the rule still reopens (`earlier_t9a_trail_with_admitted_singleton_enum_replays`, written at `827c432`).
- **Ack debt.** A message whose effective ack is `answer` adds a debt for `to_role` on the case, with `subject: Message(id)`, until it is met. `answer` with `message` pays only that debt. The refusal order of T5a applies, and the shape check uses T6a's `check_answer`.
- **The ack never moves a case.** A protocol that waits on a message keeps using the `message` need.
- **A receipt outlives its case.** A message is often emitted on the step that closes its case, as a judgment's settlement does. Its ack debt, its `read`, its deadline and its miss actions do not depend on the case being open: the debt projection lists unmet `Message` debts on closed cases too, and `answer` with `message` selects that debt before the `CASE_NOT_OPEN` check, which stays for state debts. Seat eligibility is the one the case had when it closed. The debt ends when the ack is met or the last miss action has run.

## 3. Module Map

| Module | Change |
|---|---|
| `telar-core::protocol` | `AckDecl`, `MissPolicy`, `protocol.acks`, `effective_ack`, built-in `ack` shape |
| `telar-core::case` | Ack debts, `read` and ack admission, deadline evaluation, miss actions, replay |
| `telar-core::trail`, `telar-store` | Three facts, `OpenOrigin::AckMissed`, round-trip |
| `telar-scenario` | `read` input, `answer.message`, `step.bind.message`, ack debts in `expect` |
| `docs/design/std-ack.md` | The built-in shape and std's default policy: `[redeliver, open(<installation's protocol>, <responsible role>)]` |

## 4. Boundaries

| Boundary | Single source of truth | Single decode path | Conformance test |
|---|---|---|---|
| Spec JSON | `telar.spec.v1.schema.json` | Existing admission. `AckDecl` is decoded once, and `effective_ack` is the only resolver | Negatives: `within: 0`, `within: 5000.0` (decoded from the token with `json_integer_u64`), empty `onMiss`, `open` to an undeclared protocol or role, `dataMap` naming a field outside `openData` or leaving out a required one |
| Scenario inputs | `telar.scenario.v1.schema.json` | `load_scenario_from_str` | A `read` from a seat of another role refused (`WRONG_ROLE`). `read` of an unknown message alias fails at load |
| Built-in `ack` | `std-ack-parity.json` | `check_answer` on the built-in schema | Fixture run in Rust and telar-guild |
| Trail replay | `Fact` plus `StoredEntry::check` | The shared `WorldReducer` | Tamper tests: duplicate `ack-missed`, early `ack-missed`, `ack-missed` after the ack was met, `CaseOpened{AckMissed}` with no matching miss, a due miss removed from a clock batch, a redelivery or open removed after its miss, a `message-read` with no delivery |

## 5. Invariants as Types

| Type | Invariant | Failure it rules out |
|---|---|---|
| `AckDecl` | `None` has no deadline. `Read` and `Answer` always have `within` and a non-empty `MissPolicy` | A deadline nobody handles, or a policy with no deadline |
| `DurationMs(NonZeroU64)` | Decoded with `json_integer_u64` | `5000.0` read as an integer, a zero deadline |
| `MissPolicy(NonEmptyVec<MissAction>)` | Attempt k maps to at most one action | A miss firing two policies |
| `DebtSubject` | A state debt and an ack debt never share a subject | An ack payment discharging a state debt |
| `Message` debts projected regardless of case phase | A message sent on a closing step can still be acked | An ack nobody can pay, read as a miss |
| `(FactId, Attempt)` unique, checked by the reducer | One `ack-missed` per attempt | Firing twice |
| Read and ack admitted only after a delivery to that seat | An ack follows a delivery | A withheld message marked read, its miss suppressed |
| `ClockAdvanced` and due-miss recomputation in replay | Every due miss and its effect are in the trail | A trail that silently drops a miss |

Threat model: honest mistakes in specs and scenario drivers. A host that reports `read` falsely is trusted, as `bind-seat` is.

## 6. Cross-Repo Contracts

| Contract | Owner | Consumer |
|---|---|---|
| `messageDecl.ack`, `protocol.acks`, the built-in `ack` shape and its fixture | telar | telar-guild `defineMessageKind` (T9 PR 1) |
| std's default miss policy shape (`std-ack.md`) | telar | telar-guild `defaultMissPolicy` |
| `message-read`, `message-acked`, `ack-missed`, `clock-advanced` facts | telar | telar-guild `ackMeasures` query (T9 PR 3) |
| `MissAction::Open.dataMap` with `$message` and `$literal` | telar | telar-guild `MissAction` and `defaultMissPolicy` (T9 PR 1) |
| `bind-seat.labels` (from T7a) | telar | telar-guild scenarios set `runtime`, `model` and `account` labels |

## 7. Size Plan

About 2,800 changed lines in 4 PRs, on T6a PR 4 and T7a PR 3 (labels). Generated files: none.

| PR | Scope | Est. lines | Proof |
|---|---|---:|---|
| 1 | Schema (`ack`, `acks`, built-in `ack`, `dataMap`), `AckDecl`, `effective_ack`, four facts and `OpenOrigin::AckMissed` with store round-trip; preflight reports `read` and `answer` acks as `UNSUPPORTED` | ~800 | Admission tests; round-trip; T2 and T5a vectors unchanged |
| 2 | Engine: ack debts, `read` and ack answers gated on delivery, clock batches, deadline evaluation, `redeliver`, `open` | ~850 | Engine tests: miss fires once per attempt, read before deadline prevents the miss, redeliver goes through the gate, open case admitted |
| 3 | Replay: due-miss recomputation, mandatory effects, delivery-before-read, and the tamper tests | ~550 | Every tamper test in §4 fails replay; untouched trails replay |
| 4 | Scenario loader and matchers (`read`, `answer.message`, `step.bind.message`, ack debts); preflight enables acks; `std-ack.md`, parity fixture; scenario suite | ~700 | `telar scenario run` with replay: read ack met, answer ack met, two misses then silence |

## 8. First Failing Tests

1. `ack_missed_fires_once_per_attempt_then_silence` (PR 2).
2. `read_before_deadline_prevents_miss` (PR 2).
3. `redeliver_goes_through_send_gate` (PR 2).
4. `duplicate_ack_missed_fails_replay` and `removed_due_miss_fails_replay` (PR 3).
5. `read_without_delivery_is_refused` (PR 2).
6. `open_miss_fills_data_map_from_message` (PR 2).
8. `ack_debt_on_closed_case_is_payable` and `ack_on_closed_case_misses_when_unpaid` (PR 2).
7. `protocol_acks_override_message_kind_ack` (PR 1).

## 9. Out of Scope

- Notifications to a person's channel (push, voice). A miss opens a case. What reaches a person is the installation's.
- Returning a `Cannot` ack to the sender as a debt (telar-guild T9, open question).
- Measures and queries. They read these facts in the installation.

## 10. Binding Builder Requirements

From design review round 2. Each is binding and proved by its named test.

| Requirement | Test |
|---|---|
| Deadline boundary: the deadline is the last instant a receipt counts. A batch at time `t` first records the misses whose deadline is strictly before `t`, then applies its own input. So a receipt at exactly the deadline meets the ack, and one a millisecond after it is recorded after that attempt's miss. Live and replay order them the same way | `receipt_at_deadline_boundary_live_and_replay`: receipts at deadline − 1 ms and at the deadline meet the ack, one at deadline + 1 ms follows the miss, each live and on replay (PR 2, replay half in PR 3) |

## 11. Addendum for PRs 2–4 (Post-T6a / T7a / T8a / T9a-1)

Settled against `telar` `main` (`a44a355`, T8a) and the T7a (`origin/t7a/4b`), T6a (`origin/t6a/5b`), and T9a slice 1 (`origin/t9a/2`) stacks. PR 1 (`#77`, `#78`) already landed `AckDecl`, `DurationMs`, `MissPolicy`, `builtin_ack_schema()`, `AnswerShape::ack()`, the four trail facts, and `OpenOrigin::AckMissed`. PRs 2a–4 build on T7a + T6a + PR 1 with the exact seams below.

### 11.1 `Attempt` in `protocol` and `MissPolicy` Cleanup

1. Move `Attempt(NonZeroU32)` from `crates/telar-core/src/trail/lib/mod.rs` to `crates/telar-core/src/protocol/lib/ids.rs` (beside `FactId`, which T6a already moved), and re-export `pub use crate::protocol::Attempt;` from `telar-core::trail` so external callers keep working.
2. Add `Attempt::next(self) -> Option<Self>` (`self.0.checked_add(1).map(Self)`).
3. Change `MissPolicy::action_for(&self, attempt: Attempt) -> Option<&MissAction>` (zero is unrepresentable) and back `MissPolicy` with T6a's `protocol::NonEmptyVec<MissAction>` instead of `Vec<MissAction>`.
4. Delete the duplicate `parse_attempt` / `encode_attempt` helpers between `trail/lib/acks.rs` and `trail/lib/codec.rs`; keep one pair in `trail/lib/codec.rs`.
5. Adapt `protocol::builtin_ack_schema()` to T6a's `TypeSchema { kind, annotations }` struct with descriptions on `Understood`, `WillDo`, and `Cannot.reason` so `answer_instructions` and `telar draft` work on `"ack"` debts without special cases.

### 11.2 `RecordedMessage`, `PendingDelivery`, and Uniform Policy Progression (`case/lib/delivery.rs`)

T6a's `RecordedMessage` collapses delivered and withheld seats into one `settled_seats` set and drops the emission timestamp, and `PendingDelivery` hard-codes `Attempt::FIRST`. Replace them with:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::case) enum AckStatus {
    None,      // effective_ack == AckDecl::None
    Open,      // unmet; payable (if Answer) and eligible for due misses while policy has an action
    Met,       // met by MessageRead (for Read) or MessageAcked (for Answer)
    Exhausted, // last MissAction ran as Open (handed off; debt closed, no further misses)
}

#[derive(Debug, Clone)]
pub(in crate::case) struct RecordedMessage {
    pub fact_id: FactId,
    pub to_role: RoleName,
    pub message_kind: MessageKindName,
    pub rendered: String,
    pub recorded_at: TimestampMs,          // from MessageRecorded Entry::at()
    pub delivered_seats: BTreeSet<SeatId>, // monotonic; populated ONLY by Fact::MessageDelivered
    pub withheld_seats: BTreeSet<SeatId>,  // withheld on current_attempt; cleared on Redeliver
    pub current_attempt: Attempt,          // starts at Attempt::FIRST; increments on EVERY AckMissed
    pub deadline_base_at: TimestampMs,     // recorded_at for Attempt 1; AckMissed Entry::at() for Attempt k+1
    pub ack_status: AckStatus,
    pub missed_attempts: BTreeSet<Attempt>, // enforces (FactId, Attempt) uniqueness in reducer
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::case) struct PendingDelivery {
    pub case_id: CaseId,
    pub message: FactId,
    pub seat_id: SeatId,
    pub attempt: Attempt,
}
```

Rules:
- **Delivered vs. withheld stays strictly separate:** `apply_delivery_fact` inserts into `msg.delivered_seats` ONLY on `Fact::MessageDelivered(MessageDelivery)` (and removes `seat_id` from `withheld_seats` if a prior attempt had withheld it); `Fact::MessageWithheld` inserts ONLY into `msg.withheld_seats`. `record_read`, message-subject `admit_answer`/`submit_answer`, and replay of `MessageRead`/`MessageAcked` check `msg.delivered_seats.contains(seat_id)` exclusively — a withheld seat is always refused with `MESSAGE_NOT_DELIVERED`. A later denial does not erase an earlier `MessageDelivered` for the same `(message, seat_id)` (receipt eligibility is per message and seat, not per attempt).
- **`PendingDelivery.attempt` replaces the `Attempt::FIRST` hard-code:** `record_message_and_queue_deliveries` passes `entry.at()` via `MessageMeta` and queues `Attempt::FIRST`; `drain_pending_deliveries` passes `pending.attempt` into `MessageDelivery::from_verdict` and `Fact::MessageWithheld`; `apply_delivery_fact` checks `expected.attempt == attempt` instead of `attempt == Attempt::FIRST`.
- **Uniform attempt progression across every admitted policy (amends §2 debt-lifetime wording):** Every `Fact::AckMissed { attempt, action, .. }` at `entry.at()` requires `attempt == msg.current_attempt` and `!msg.missed_attempts.contains(&attempt)`, inserts `attempt` into `msg.missed_attempts`, updates `msg.deadline_base_at = entry.at()`, and advances `msg.current_attempt = attempt.next()` (for **both** `Redeliver` and `Open`, so multi-open policies such as `[Open(A), Open(B)]` fire `Open(A)` at `t0 + within` and `Open(B)` at `t1 + within` cleanly):
  - For `MissActionKind::Redeliver`: clear `msg.withheld_seats` and queue `PendingDelivery { case_id, message, seat_id, attempt: next_attempt }` for every currently active eligible seat of `msg.to_role` in `BTreeMap` `SeatId` order.
  - For `MissActionKind::Open`: require the immediately following `CaseOpened { origin: AckMissed { message, attempt }, .. }` (see §11.4).
  - **Policy exhaustion (reconciling §2 with terminal `Redeliver`):** `debts()` is a pure function of `CaseTable` (never `Clock::now()`). When `policy.action_for(next_attempt)` is `None` (the last action in `onMiss` has just run):
    - If `action == MissActionKind::Open`: set `msg.ack_status = AckStatus::Exhausted` immediately (the debt ends when the final escalation case opens; no further misses fire).
    - If `action == MissActionKind::Redeliver`: keep `msg.ack_status = AckStatus::Open` so the freshly redelivered attempt `next_attempt` remains readable/payable by delivered seats; no further `ack-missed` ever fires because `policy.action_for(next_attempt)` is `None`. This explicitly refines §2's "the debt ends when the ack is met or the last miss action has run" so a terminal `Redeliver` is never dead on arrival: the debt ends when the ack is met, or when a final `Open` miss hands it off.
- **Late `bind_seat` delivery on closed cases:** in `queue_seat_bound_deliveries`, keep T6a's rule for `CasePhase::Open` (`msg.current_attempt` for unsettled seats). For `CasePhase::Closed | CasePhase::Cancelled`, queue `msg.current_attempt` ONLY for messages with `msg.ack_status == AckStatus::Open` that are not yet in `delivered_seats` or `withheld_seats` for `seat_id` (so seat handoff across `close-seat` + `bind-seat` receives a recorded delivery and can pay an outliving ack debt, while closed cases without open acks get no spurious deliveries).

### 11.3 Widening `queries.rs` and `engine_ops.rs` Without Weakening Closed-Case Immutability

Keep state-mutating operations and receipt operations separated by typed guards so a closed or cancelled case can never change state, data, bounds, or emit new messages, while seat-free host operations (`cancel_case`) keep their phase-only guard.

1. **`queries.rs` (`compute_case_debts`):** split into two composed functions:
   - `compute_state_debts(artifacts, table, rec, viewer)`: returns `Vec::new()` immediately when `rec.snapshot.phase() != CasePhase::Open`. Emits `OpenDebt` with `subject: DebtSubject::State` (pending bound or reachable `(state, role)` shapes with T7a seat-label filtering).
   - `compute_ack_debts(artifacts, rec)`: runs for **every** `CasePhase` (`Open`, `Closed`, `Cancelled`, `FinalPendingEffects`). Uses `rec.snapshot.spec_version()` (pinned artifact, never `engine.spec_cases()`). For each `msg` in `rec.messages` with `msg.ack_status == AckStatus::Open` and `effective_ack(pinned_spec, proto, &msg.message_kind) == AckDecl::Answer { shape, .. }`, emits `OpenDebt { case_id, role: msg.to_role, shape: AnswerShape::from_ack_schema(shape), variants: None, reason: None, subject: DebtSubject::Message(msg.fact_id) }`.
   - `compute_seat_debts` continues checking `seat_eligible_for_case(active, case_id, scope)`; because `case_id` and `scope` are immutable after `CaseOpened`, eligibility on a closed case matches eligibility when it closed.
2. **`engine_ops.rs` (three distinct guards — no seat added to `cancel_case`):**
   - `cancel_case`: keeps its existing **phase-only guard** (`CasePhase::Open | CasePhase::FinalPendingEffects`, else `InvalidCancel`, taking **no `seat_id`**). Runs `stage_due_misses_prefix` at batch start like every other batch writer.
   - `check_open_case_and_seat(table, case_id, seat_id) -> Result<(&CaseRecord, EligibleSeat<'_>), EngineError>`: keeps `rec.snapshot.phase() != CasePhase::Open => Err(CaseNotOpen)`. Called ONLY by seat-scoped open-case operations (`DebtSubject::State` admit/submit and `send_message`).
   - `check_receipt_case_and_seat(table, case_id, seat_id) -> Result<(&CaseRecord, EligibleSeat<'_>), EngineError>`: checks `UnknownCase`, `UnknownSeat`, `SeatClosed`, `SeatNotEligible` across all `CasePhase`s. Called ONLY by seat-scoped receipt operations (`record_read` and `DebtSubject::Message(_)` admit/submit).
3. **One answer admission path (`admit_answer` + `submit_answer`) preserving T5a refusal order (ADR 0022) and post-miss delivery:**
   - Extend `Engine::admit_answer` (`&self`) to take `subject: DebtSubject`. `AdmittedAnswer` keeps `debt` and `payload`: `stage_message_ack` re-reads the pinned spec from the case and re-runs the checks, so a stored `spec_version` would have no reader. Never add a second ack admission path.
   - Extend `resolve_debt_schema` in `case/lib/answer.rs` to map `AnswerShape::ack()` to `protocol::builtin_ack_schema()` alongside `AnswerShape::bound_resolution()` and `spec.schemas().get(name)`.
   - **Pre-staging check in `admit_answer(&self)` for `DebtSubject::Message(msg_id)`:** checks (1) `check_receipt_case_and_seat`, (2) message exists with `AckDecl::Answer` and `ack_status == AckStatus::Open` (`DebtNotOpen`), (3) **schema check** via `check_answer(pinned_spec, &ack_debt, payload, validators)` (`InvalidAnswerShape { problems }`), and (4) **role match** `eligible.role() == &msg.to_role` (`WrongRole`). It deliberately defers the authoritative `delivered_seats` check to `stage_message_ack` inside `submit_answer` / `rehearse_answer` because a due `Redeliver` prefix in the same batch can deliver attempt `k + 1` to `seat_id` right before the ack is applied (while an invalid payload or wrong role fails immediately without running any miss prefix).
   - **Authoritative staging in `stage_message_ack(staged, (case_id, msg_id, seat_id, payload), validators)`** (called by live `submit_answer`, live `rehearse_answer`, AND replay — §11.4): runs **after** `stage_due_misses_prefix` on the post-miss `staged.table` with full T5a refusal order:
     1. `check_receipt_case_and_seat` (`UnknownCase` → `UnknownSeat` → `SeatClosed` → `SeatNotEligible`),
     2. message exists with `AckDecl::Answer` and `ack_status == AckStatus::Open` (`DebtNotOpen` — e.g., if a due final `Open` miss in the prefix just exhausted the ack),
     3. **schema check** via `check_answer(pinned_spec, &ack_debt, payload, validators)` (`InvalidAnswerShape { problems }`),
     4. **role match** `eligible.role() == &msg.to_role` (`WrongRole`),
     5. **authoritative delivery check** `msg.delivered_seats.contains(seat_id)` (`MessageNotDelivered`).
     Then derives `role = eligible.role().clone()` from the seat (never from a recorded fact field), stages `Fact::MessageAcked { case_id, message: msg_id, seat_id, role, payload }`, and does not move `case_id`. Because `submit_answer` and `rehearse_answer` drop `staged` on any error, a refused `MessageNotDelivered` or `DebtNotOpen` appends nothing (preserving formal property E3).
   - **Authoritative staging in `stage_record_read(staged, (case_id, message, seat_id))`** (called by live `record_read` AND replay — §11.4): runs **after** `stage_due_misses_prefix` on the post-miss `staged.table`, checks `check_receipt_case_and_seat`, message exists (`DebtNotOpen`), `eligible.role() == &msg.to_role` (`WrongRole`), and `msg.delivered_seats.contains(seat_id)` (`MessageNotDelivered`), stages `Fact::MessageRead`, and marks `ack_status = AckStatus::Met` if `effective_ack` is `AckDecl::Read` (recording `MessageRead` is also valid for `Answer` and `None` messages so time-to-read measures work).

### 11.4 Replay Re-Runs Live Staging at the One Batch Timestamp (Lesson 21)

Instead of specifying batches twice (once in live staging and once as a prose replay grammar), T9a's replay verifier **re-runs the live staging functions** on the batch's recorded host input at the batch's single timestamp, feeding recorded outside answers (plugin checks and send-hook verdicts) from the batch's own facts, and requires the produced facts to equal the recorded facts.

Place one pure module `crates/telar-core/src/case/lib/acks.rs` shared by live `Engine`, `replay_from_store_with`, and `Engine::open_existing`. Unify `Engine::open_existing` (`engine.rs:295`) onto the **same** `WorldReducer::replay_entries` verifier used by `replay_from_store_with` (deleting `open_existing`'s duplicate entry loop).

- **Pure helpers:**
  - `due_misses(artifacts, table, batch_at: TimestampMs) -> Vec<DueMiss>`: scans cases in `BTreeMap` `CaseId` order, messages in emission order; yields every message with `ack_status == AckStatus::Open`, `effective_ack` having `(within, on_miss)`, `on_miss.action_for(msg.current_attempt) == Some(action)`, and `deadline_at < batch_at` (strict `<`, preserving §10 where a receipt at `== deadline_at` beats the miss).
  - `resolve_miss_open_data(msg, case_id, data_map) -> DataMap`: one pure mapper for `MissAction::Open.dataMap` (`$message: id|kind|toRole|case`, `$literal`).
  - `RecordedSendGate`: implements `SendGate` for replay by consuming `ExtensionObserved(ExtensionPoint::Hook(name))` entries **in lockstep from the replay cursor** (`batch[cursor]`) as live staging calls `decide_and_stage_hook`, verifying `point == spec.hooks().send` and `obs.input_digest == InputDigest::from_hook_args(&input.to_hook_args())`, and returning the recorded `SendVerdict` (failing replay on any missing or mismatched hook observation, and leaving any later Step 3c host-input hook observations untouched in `batch[cursor..]`).
- **Live staging shared across ALL batch writers (including multi-fact and direct writers):**
  - **Every** batch-writing method on `Engine` — `open_case`, `open_case_with`, `bind_seat`, `close_seat`, `set_role_availability`, `observe_check` (multi-fact), `submit_answer` (state, bound, message ack), `rehearse_answer`, `send_message`, `cancel_case`, `advance_clock`, `record_read`, `check_step_bound` (`BOUND_REACHED`), and **`record_extension_observation`** (moved off its `store.append_batch` bypass onto `begin_batch`, still returning the committed extension `Entry`) — begins with one timestamp `staged.at = clock.now_utc_ms()` stamped on every entry in the batch, then runs:
    1. *(Optional clock header, `advance_clock` only)*: stage `Fact::ClockAdvanced { at_ms }` at index 0 with `at_ms = JsonInteger::from_i64(staged.at.as_i64())` (ensuring a zero-miss tick still appends 1 entry, preserving E2).
    2. **`stage_due_misses_prefix(staged, send_gate)`**: computes `due_misses(artifacts, &staged.table, staged.at)` in `(case_id, message)` order. For each due miss `m`, stages `Fact::AckMissed`, and immediately settles `m`'s mandatory effect before the next miss or host input:
       - `Redeliver`: immediately calls `drain_pending_deliveries(staged, send_gate)` until `pending_deliveries` is empty (`[ExtensionObserved(hook:send)?, MessageDelivered | MessageWithheld(attempt = m.attempt + 1)]` per eligible seat in `SeatId` order).
       - `Open`: immediately stages `Fact::CaseOpened { origin: OpenOrigin::AckMissed { message, attempt }, data: resolve_miss_open_data(...), links_bounds: proto.links_bounds(), tracks_delivery: true, parent: None, scope: None }` (the child-effect rule: the reducer refuses `links_bounds: true` on a protocol with no linked bounds).
    3. **Host input segment**: runs the operation's own staging (which may emit 0 facts for `advance_clock`, 1 fact for `record_read`/`stage_message_ack`/`record_extension_observation`, or multiple facts such as `observe_check`'s one `CheckObserved(Observed)` per listening case or `cancel_case`'s cascading `CaseCancelled` + `ChildEnded`).
    4. **Post-input cascade (`stage_cascade_and_deliveries`)**: `advance_ready_steps` over `batch_touched`, `stage_stays`, `drain_pending_deliveries` (for messages emitted in step 3/4 or late `SeatBound` deliveries), then `verify_table_batch_complete`.
- **Shared replay verification (`WorldReducer::replay_entries`, used by both `replay_from_store_with` and `Engine::open_existing`):**
  1. **A7 checked boundary first (BR3):** Run `StoredEntry::check` and batch contiguity checks (`check_and_verify_batches`) before inspecting timestamps or building recorded-answer adapters (`BatchEvaluator`/`RecordedPlugins` and lockstep `RecordedSendGate`), never falling back to live plugins or hooks.
  2. **Single batch timestamp check (F8):** Require every entry `e` in `batch` to have `e.at() == batch[0].at()` (`batch_at`), else fail with `ReplayError::InconsistentBatchTimestamp`.
  3. **Clock header & due-miss prefix (re-run live staging):**
     - Treat `batch[0]` being `ClockAdvanced` as the batch discriminator and generate the clock header through the same live clock-staging function at `batch_at` (BR1; rejecting `at_ms.as_i64() != batch_at.as_i64()` and any `ClockAdvanced` after index 0).
     - Run the exact live `stage_due_misses_prefix` at `batch_at` with lockstep `RecordedSendGate` and compare the produced prefix facts **fact for fact** against `batch[cursor .. cursor + k]` (exact `Fact` equality on every field; for `CaseOpened`, exact equality on `protocol`, `parent`, `for_role`, `scope`, `data`, `predecessor`, `origin`, `links_bounds`, `tracks_deliveries` plus fresh `recorded.case_id`, adopting `recorded.case_id` in `staged.table`). Missing due misses fail with `MISSING_DUE_MISS`; missing/moved/altered redeliveries, denials, or miss-opened cases fail with `MISSING_MISS_EFFECT`. Advance `cursor += k`.
  4. **Post-prefix segment (`batch[cursor..]` — F10 full live-staging replay whenever the prefix is non-empty):**
     - **Non-empty miss prefix (`k > 0`), OR `advance_clock`, OR receipt batch (`MessageRead` / `MessageAcked`):** Replay the **entire** remainder of the batch through live staging! Extract the recorded host input from `batch[cursor..]` (absent for `advance_clock`; `(case_id, message, seat_id)` for `MessageRead`; `(case_id, message, seat_id, payload)` ignoring `recorded.role` for `MessageAcked`; or the corresponding host input for any existing `Engine` operation — `open_case`, `observe_check`, state/bound `submit_answer`, `send_message`, `cancel_case`, `bind_seat`, `close_seat`, `set_role_availability`, `record_extension_observation`, or `check_step_bound` `BoundLimitReached`), invoke its existing live staging function followed by `stage_cascade_and_deliveries` using `BatchEvaluator`/`RecordedPlugins` + lockstep `RecordedSendGate`, and require `batch[cursor..]` to equal the produced facts **fact for fact** (with all hook observations consumed). Because the entire batch is re-staged, moving a miss-caused step ahead of an older host input (F10) or tampering with `MessageAcked.role` (F7) fails fact-for-fact comparison on both replay entry points automatically.
     - **Entry for entry, every field (t9a/5):** a re-staged batch is accepted only if the entries live staging produces are equal to the recorded batch in order and in every field live writes: `batch_id`, `id`, `at`, `spec_version`, `provenance` and `fact` (`acks.rs::written`). The store assigns `seq`, so it is not compared. Replay seeds the batch, fact, case, seat and hook-step counters from the earlier trail the way `Engine::open_existing` does, so a forged id fails. Replay takes only these from the recorded batch: its time, the spec its first entry names, the recorded plugin answers and send-gate verdicts, and the host input. An `observe_check` input is only `(check, args, ok, hint)` from its first row. Replay selects the listening cases with the live `check_recipients` on the table before the miss prefix and stages them with `stage_world_check`. A removed observation and rows from two world inputs grouped as one both fail. A single-fact host input (`open_case`, `bind_seat`, `close_seat`, `set_role_availability`, an input `record_extension_observation`, `BoundLimitReached`) is copied. Replay regenerates the ids and flags the engine generates for it: the case id, `links_bounds` and `tracks_delivery` through the live `opened_fact`, and the seat id. Replay also rebuilds its provenance as the live writer fixes it for that input kind (`acks.rs::single_fact_input_method`): source `engine`, the writer's method and no `ref`. The one field kept from the recording is the `ref` of an input `record_extension_observation`, the only provenance field a caller supplies (`acks.rs::stage_recorded_input`). Every entry's provenance is compared.
     - **Empty miss prefix (`k == 0`) on existing T5a–T8a host-input batches** (`open_case`, multi-fact `observe_check`, state/bound `submit_answer`, `send_message`, cascading `cancel_case`, `bind_seat`, `close_seat`, `set_role_availability`, standalone `record_extension_observation`, and standalone `check_step_bound` `BoundLimitReached`): keep the existing shared `apply_entry_to_table` + `verify_table_batch_complete` per-fact verifier (with `batch_touched`, `select_step`, T6a delivery settlement, and rejecting any stray `ClockAdvanced`/`AckMissed`/`MessageRead`/`MessageAcked`/`OpenOrigin::AckMissed`).
- **What this replaces now vs. what moves in the gardening pass (ADR queued):**
  - **Replaced now in T9a:** `ClockAdvanced`, all `AckMissed` + mandatory `Redeliver`/`Open` effects, `MessageRead`, `MessageAcked`, **every batch with a non-empty due-miss prefix (host input, cascade, and deliveries included)**, and `Engine::open_existing`'s duplicate replay loop.
  - **Kept on existing per-fact reducers until the post-Milestone-B gardening pass:** empty-prefix (`k == 0`) T5a–T8a host-input batches (`open_case`, `observe_check`, state/bound `submit_answer`, `send_message`, `cancel_case`, `bind_seat`, `close_seat`, `set_role_availability`, `record_extension_observation`, and `check_step_bound` `BoundLimitReached`).
  - **Queued for gardening pass:** an engine-wide ADR ("Replay re-runs live staging for every batch") migrating empty-prefix T5a–T8a batches onto the same `BatchInput` + `stage_batch` + fact-for-fact verifier and retiring the per-fact replay verifiers.
- **Constructors & `SendGate`:** `Engine::new` and `Engine::open_existing` take both `evaluators: Box<dyn CheckEvaluator>` (T7a) and `send_gate: Option<Box<dyn SendGate>>` (T6a). `redeliver` runs through that same required `send_gate` (no `AllowAll` fallback; Lesson 20).

### 11.5 Scoping Step Evaluation to Batch-Touched Cases Including Affected Parents (T7a r1 F2)

In T7a, `find_next_step` (`engine.rs:857`) and `stage_stays` (`engine.rs:911`) iterate over every `case_id` in `staged.table.cases`. With T9a, every `clock-advanced` tick or closed-case `read`/`ack` would re-invoke plugin evaluators on every unrelated waiting case in the world.

Fix in `CaseTable` (shared by live and replay):
1. Add `pub batch_touched: BTreeSet<CaseId>` on `CaseTable` (cleared at end of batch alongside `batch_entered`, `batch_answers`, `batch_messages`).
2. Populate `batch_touched` inside `apply_entry_to_table` strictly for cases whose own needs OR direct-parent `children` needs can change:
   - `CaseOpened { case_id, parent, .. }` → insert `case_id`, AND if `parent` is `Some(pid)`, insert `pid` (covers `children(condition: state, state: <start>, allowEmpty: false)`).
   - `StepTaken { case_id, .. }` | `CaseDataRecorded { case_id, .. }` → insert `case_id`, AND if `rec.snapshot.parent()` is `Some(pid)`, insert `pid` (covers `ChildrenCondition::State` on non-final child transitions and T8a `children.where` filters reading mutable child data).
   - `ChildEnded { parent_case_id, .. }` → insert `parent_case_id` (covers `ChildrenCondition::Ended` and `EndedIn`).
   - `CheckObserved { case_id, .. }` | `AnswerRecorded { case_id, .. }` | `AuthorizationRecorded { case_id, .. }` | `MessageRecorded { case_id, .. }` | `BoundLimitReached { case_id, .. }` | `BoundResolved { case_id, .. }` → insert `case_id` (none of these are directly readable by a parent's `NeedSpec`; if they trigger a step or data write on `case_id`, that `StepTaken` / `CaseDataRecorded` inserts `parent` immediately).
   - `ClockAdvanced`, `MessageDelivered`, `MessageWithheld`, `MessageRead`, `MessageAcked`, `AckMissed`, `SeatBound`, `SeatClosed`, `RoleAvailabilityChanged`, `ExtensionObserved` → insert **nothing**.
3. Restrict `Engine::find_next_step`, `Engine::stage_stays`, and replay's `verify_table_batch_complete` step/stay checks to `table.batch_touched` (in deterministic `BTreeSet` order), keeping `table.batch_entered` for deciding-state entry checks.
4. Soundness: `CaseRecord.children` tracks direct children only (`NeedSpec::Children` never inspects grandchildren transitively), no `NeedSpec` depends on seats or role availability, and `std` checks are pure functions of a case's own resolved args. Thus a `clock-advanced` tick with no `open` miss touches zero cases and invokes zero evaluators; a child moving to a non-final state or updating filtered data touches both the child and its direct parent while leaving unrelated waiting cases untouched.

### 11.6 Additional Binding Tests and Formal Guard

| Requirement | Test / Mutant |
|---|---|
| Batch timestamp equality enforced on replay (F8) | `mixed_batch_timestamp_fails_both_replay_paths`: changing `MessageRead.at` from 111 to 110 in `[AckMissed@111, MessageDelivered@111, MessageRead@110]` fails both `replay_from_store_with` and `Engine::open_existing` with `InconsistentBatchTimestamp` (PR 2a / PR 2b) |
| Multi-fact host input (`observe_check` matching 2 cases) and standalone `record_extension_observation` with an overdue message (F2) | `multi_case_observe_check_and_extension_observation_with_due_miss`: both emit due miss + mandatory effect before their own facts and replay cleanly on both replay entry points (PR 2b) |
| Live-written multi-miss & mixed miss+input batches replay via re-run staging on both `replay_from_store_with` and `Engine::open_existing`; removing or moving a denial fails both (F2) | `overdue_redeliver_before_input_replays_and_moved_denial_fails_both_replay_paths` (PR 2b) |
| Every admitted policy progresses cleanly (`[Open(A), Open(B)]` runs A then B then exhausts; terminal `[Redeliver]` stays payable on attempt 2 then silence) (F3) | `policy_open_then_open_and_terminal_redeliver_live_and_replay` (PR 2b) |
| Child non-final state & data updates advance waiting parent while unrelated plugin evaluator is never invoked (nor on clock ticks) (F1) | `child_nonfinal_state_and_data_touch_parent_without_calling_unrelated_plugin` (PR 2a) and `clock_tick_does_not_call_unrelated_plugin_evaluator` (PR 2b) |
| Closed-case immutability stays intact while ack debts stay payable; seat-free `cancel_case` still works with no seats (F9) | `closed_case_rejects_state_answer_message_and_cancel_while_accepting_ack_and_read` and `seatless_cancel_case_still_succeeds_with_due_miss` (PR 2b / PR 2c) |
| T5a refusal precedence on ack debts (`INVALID_ANSWER_SHAPE` before `WRONG_ROLE` before `MESSAGE_NOT_DELIVERED`) (F4) | `wrong_role_invalid_ack_payload_returns_invalid_answer_shape_before_wrong_role` (PR 2c) |
| Withheld attempt 1 redelivered and acked at the same batch boundary (F6) | `withheld_attempt1_redelivered_and_acked_in_same_batch`: attempt 1 withheld at 100, gate allows at 111, `admit_answer` + `submit_answer` commits `[AckMissed, HookObs(allow), MessageDelivered(att=2), MessageAcked]` and replays cleanly on both replay entry points; same test with gate still denying returns `MESSAGE_NOT_DELIVERED` and appends nothing (PR 2c) |
| `MessageAcked.role` checked against seat role and `msg.to_role` on replay (F7) | `tampered_message_acked_role_fails_replay`: valid seat/payload `MessageAcked` with only `fact.role` changed to another declared role fails both `replay_from_store_with` and `Engine::open_existing` (PR 2c) |
| `ClockAdvanced.at_ms` must equal `Entry::at()` on replay | `clock_advanced_at_ms_mismatch_fails_replay` (PR 2b) |
| Formal explorer & mutant guard (Lesson 19) | Extend `core-formal` explorer with an ack-bearing message + clock advance + closed-case receipt + withheld delivery, and add seeded mutants (skipping a due miss; treating withheld as delivered; omitting parent touch on child state change) caught by `just formal-mutants` (PR 3) |

### 11.7 Revised Vertical PR Plan for PRs 2–4 (Supersedes §7 Rows 2–4; Lesson 22 & F5)

Every PR is ≤ 850 changed lines, carries live behavior + shared replay (`replay_from_store_with` and `Engine::open_existing`) + positive & negative proofs together, and **every enabled head writes only trails that every later head can reopen** (deadline-bearing `AckDecl::Read` and `AckDecl::Answer` stay refused at `Engine::new` until the PR that ships their due-miss prefix and replay):

| PR | Scope | Est. lines | Proof in the same PR |
|---|---|---:|---|
| 1 *(done: `#77`, `#78`)* | Spec/trail schema & facts, `builtin_ack_schema()`, `AnswerShape::ack()`, `UNSUPPORTED` preflight | *(landed)* | Admission, round-trip, replay refusal |
| 2a | `Attempt` → `protocol`, `MissPolicy(NonEmptyVec)` + `action_for(Attempt)`, `builtin_ack_schema()` T6a annotations, `RecordedMessage` + `PendingDelivery.attempt`, `CaseTable.batch_touched` (with direct parent), single batch timestamp check (`InconsistentBatchTimestamp`), unified `Engine::open_existing` + `replay_from_store_with`, `record_extension_observation` via `begin_batch`; `Engine::new` refuses `AckDecl::Read` and `AckDecl::Answer` (`UNSUPPORTED`) so no deadline-bearing trail can be written yet | ~600 | `child_nonfinal_state_and_data_touch_parent_without_calling_unrelated_plugin`, batch timestamp mismatch test on both replay paths, `record_extension_observation` batch test, all existing workspace/formal tests green |
| 2b | `case/lib/acks.rs` (`due_misses`, `resolve_miss_open_data`, `RecordedSendGate`, `stage_due_misses_prefix`, `stage_record_read`), `advance_clock`, `record_read` (`check_receipt_case_and_seat`), **closed-case late `bind_seat` delivery for open `Read` acks (F5)**, uniform policy progression (`[Open, Open]` + `[Redeliver]`), full live-staging replay for clock, `MessageRead`, and every batch with a non-empty miss prefix (F10); enables `AckDecl::Read` in `Engine` while `AckDecl::Answer` remains refused until PR 2c | ~800 | `ack_missed_fires_once_per_attempt_then_silence`, `read_before_deadline_prevents_miss`, `receipt_at_deadline_boundary_live_and_replay` (read half live + replay), `redeliver_goes_through_send_gate`, `withheld_seat_refused_until_redelivery_delivers`, `open_miss_fills_data_map_from_message`, `policy_open_then_open_and_terminal_redeliver_live_and_replay`, `multi_case_observe_check_and_extension_observation_with_due_miss`, `overdue_redeliver_before_input_replays_and_moved_denial_fails_both_replay_paths`, `miss_cascade_moved_ahead_of_host_input_fails_both_replay_paths`, `bound_reached_with_due_miss_reopens_both_paths`, `mixed_miss_and_host_hook_replay_uses_recorded_answers`, `seatless_cancel_case_still_succeeds_with_due_miss`, `clock_tick_does_not_call_unrelated_plugin_evaluator`, `clock_advanced_at_ms_mismatch_fails_replay`, `mixed_batch_timestamp_fails_both_replay_paths` |
| 2c | Enables `AckDecl::Answer` in `Engine`: `queries.rs` (`compute_state_debts` + `compute_ack_debts`), `admit_answer(..., DebtSubject)` with T5a refusal order, `stage_message_ack` running post-miss in `submit_answer` + `rehearse_answer`, closed-case late `bind_seat` delivery extended to open `Answer` acks, live-staging replay for `MessageAcked` (enforcing `fact.role == eligible.role() == msg.to_role`) | ~650 | `closed_case_rejects_state_answer_message_and_cancel_while_accepting_ack_and_read`, `wrong_role_invalid_ack_payload_returns_invalid_answer_shape_before_wrong_role`, `withheld_attempt1_redelivered_and_acked_in_same_batch`, `tampered_message_acked_role_fails_replay`, `receipt_at_deadline_boundary_live_and_replay` (answer half live + replay), `reopen_2b_closed_case_read_bind_trail_on_2c`, late seat handoff on closed case for `Answer` acks, both replay entry points |
| 3 | `core-formal` explorer extension for acks, deadlines, closed-case receipts, withheld redelivery + seeded mutants | ~400 | `just formal` and `just formal-mutants` green with new T9a mutants caught |
| 4 | Scenario loader & matchers (`read`, `answer.message`, `step.bind.message`, ack debts), preflight enables acks, `docs/design/std-ack.md`, `examples/std-ack-parity.json`, scenario & CLI end-to-end suite | ~700 | `telar scenario run` + separate `telar scenario replay`: read ack met, answer ack met on closed case, two misses then silence, withheld read refused |

### 11.8 Binding Builder Requirements (Addendum Final — Round 3 Closures)

Each requirement below is binding for PRs 2a–2c and proved by its named test on both `replay_from_store_with` and `Engine::open_existing`.

| Id | Requirement | Named test |
|---|---|---|
| F5 | Closed-case late `bind_seat` delivery for an open `Read` ack lands in PR 2b (not deferred to PR 2c), so PR 2c reopens every trail PR 2b can write without `IncompleteBatchPendingDelivery` | `reopen_2b_closed_case_read_bind_trail_on_2c`: fixture written on PR 2b (closing-step `Read` ack + closed-case late `SeatBound` delivery) reopens cleanly on PR 2c on both replay entry points (PR 2c) |
| F10 | Every batch whose due-miss prefix writes anything (`k > 0`) — as well as every `ClockAdvanced`, `MessageRead`, and `MessageAcked` batch — is replayed **entirely** through live staging (host input, cascade, and deliveries included) using recorded outside answers; retained per-fact verifiers run only on empty-prefix (`k == 0`) pre-T9a batches until the gardening ADR | `miss_cascade_moved_ahead_of_host_input_fails_both_replay_paths`: moving a miss-opened case's `StepTaken` ahead of `RoleAvailabilityChanged` in `[AckMissed, CaseOpened(N), RoleAvailabilityChanged, StepTaken(N)]` fails both replay entry points (PR 2b) |
| BR1 | Share clock header staging: treat `ClockAdvanced` as the batch discriminator and generate the header with the same live staging function at `batch_at` | `clock_advanced_at_ms_mismatch_fails_replay` on both replay entry points, plus the one-entry zero-miss clock test (PR 2b) |
| BR2 | Keep the `check_step_bound` (`BoundLimitReached`) refusal writer in scope for both live due-miss staging and empty-prefix retained replay | `bound_reached_with_due_miss_reopens_both_paths`: pins the committed miss prefix and `BoundLimitReached` diagnostic when the caller receives `BOUND_REACHED`, reopening cleanly on both replay entry points (PR 2b) |
| BR3 | Keep `StoredEntry::check` ahead of timestamp checks and both recorded-answer adapters on both replay entry points (A7), using T7a's recorded plugin memo and lockstep `RecordedSendGate` with zero fallback to live plugins or hooks | `mixed_miss_and_host_hook_replay_uses_recorded_answers`: a single batch with distinct send-hook verdicts in the miss-redelivery prefix and in the host-input segment replays plugin-free on both replay entry points (PR 2b) |



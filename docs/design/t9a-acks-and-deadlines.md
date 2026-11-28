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
// step.bind gains { "message": { "kind": "<message kind>", "index": -1 } } to name emitted messages
// expect.debts[c][role] may hold an ack debt: { "message": "$m1", "shape": "ack", "variants": [...] }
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
- **Redeliver** delivers to each eligible seat through T6a's gate, with `attempt = k + 1`. **Open** opens a case at its start with `origin: AckMissed`, `forRole`, and `dataMap` resolved from the message. It is admitted like a child effect: only `openData` and fields marked `allowFromParentEffect`. Admission refuses a `dataMap` key outside the target's `openData` and a required `openData` key the map leaves out.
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

Keep state-mutating operations and receipt operations separated by typed guards so a closed or cancelled case can never change state, data, bounds, or emit new messages.

1. **`queries.rs` (`compute_case_debts`):** split into two composed functions:
   - `compute_state_debts(artifacts, table, rec, viewer)`: returns `Vec::new()` immediately when `rec.snapshot.phase() != CasePhase::Open`. Emits `OpenDebt` with `subject: DebtSubject::State` (pending bound or reachable `(state, role)` shapes with T7a seat-label filtering).
   - `compute_ack_debts(artifacts, table, rec)`: runs for **every** `CasePhase` (`Open`, `Closed`, `Cancelled`, `FinalPendingEffects`). Uses `rec.snapshot.spec_version()` (pinned artifact, never `engine.spec_cases()`). For each `msg` in `rec.messages` with `msg.ack_status == AckStatus::Open` and `effective_ack(pinned_spec, proto, &msg.message_kind) == AckDecl::Answer { shape, .. }`, emits `OpenDebt { case_id, role: msg.to_role, shape: AnswerShape::from_ack_schema(shape), variants: None, reason: None, subject: DebtSubject::Message(msg.fact_id) }`.
   - `compute_seat_debts` continues checking `seat_eligible_for_case(active, case_id, scope)`; because `case_id` and `scope` are immutable after `CaseOpened`, eligibility on a closed case matches eligibility when it closed.
2. **`engine_ops.rs` (two distinct seat/case guards):**
   - `check_open_case_and_seat(table, case_id, seat_id) -> Result<(&CaseRecord, EligibleSeat<'_>), EngineError>`: keeps `rec.snapshot.phase() != CasePhase::Open => Err(CaseNotOpen)`. Every state-mutating entry (`DebtSubject::State` admit/submit, `send_message`, `cancel_case`) calls ONLY this guard.
   - `check_receipt_case_and_seat(table, case_id, seat_id) -> Result<(&CaseRecord, EligibleSeat<'_>), EngineError>`: checks `UnknownCase`, `UnknownSeat`, `SeatClosed`, `SeatNotEligible` across all `CasePhase`s. Called ONLY by `record_read` and `DebtSubject::Message(_)` admit/submit.
3. **One answer admission path (`admit_answer` + `submit_answer`) preserving T5a refusal order (ADR 0022):**
   - Extend `Engine::admit_answer` to take `subject: DebtSubject` (and store `spec_version: CasesHash` on `AdmittedAnswer` alongside `debt: OpenDebt`). Never add a second ack admission path.
   - Extend `resolve_debt_schema` in `case/lib/answer.rs` to map `AnswerShape::ack()` to `protocol::builtin_ack_schema()` alongside `AnswerShape::bound_resolution()` and `spec.schemas().get(name)`.
   - For `DebtSubject::Message(msg_id)`, the closed-case exception removes only `CaseNotOpen`; T5a's refusal precedence (`INVALID_ANSWER_SHAPE` before `WRONG_ROLE`) stays intact:
     1. `check_receipt_case_and_seat` (`UnknownCase` → `UnknownSeat` → `SeatClosed` → `SeatNotEligible`),
     2. message lookup in `rec.messages` and `AckDecl::Answer` + `ack_status == AckStatus::Open` (`DebtNotOpen`),
     3. **schema check** via `check_answer(pinned_spec, &ack_debt, payload, validators)` (`InvalidAnswerShape { problems }`),
     4. **role match** `eligible.role() == &msg.to_role` (`WrongRole`),
     5. **delivery check** `msg.delivered_seats.contains(seat_id)` (`MessageNotDelivered`).
   - On `submit_answer(seat_id, admitted)` when `admitted.debt().subject()` is `DebtSubject::Message(msg_id)`: run Phase 2 due misses first (§11.4), re-verify `check_receipt_case_and_seat` + `ack_status == AckStatus::Open` + `delivered_seats.contains(seat_id)` on `staged.table` (with `check_answer` already proved on `admitted`, and re-checked in shared replay!), stage `Fact::MessageAcked` (Phase 3), then run Phase 4 (`advance_ready_steps` over `batch_touched`, `stage_stays`, trailing `drain_pending_deliveries`), and commit. `MessageAcked` never moves `case_id`.
   - `Engine::record_read(case_id, message, seat_id)`: run Phase 2 due misses first (§11.4), check `check_receipt_case_and_seat`, message exists (`UnknownMessage` / `DebtNotOpen`), `eligible.role() == &msg.to_role` (`WrongRole`), `msg.delivered_seats.contains(seat_id)` (`MessageNotDelivered`), stage `Fact::MessageRead` (Phase 3), mark `ack_status = AckStatus::Met` if `effective_ack` is `AckDecl::Read` (recording `MessageRead` is also valid for `Answer` and `None` messages so time-to-read measures work), run Phase 4, and commit.
   - **Shared replay validation for receipts:** Replay of `Fact::MessageRead` and `Fact::MessageAcked` executes the same reducer checks — active eligible seat on the case, `msg` exists, `seat.role() == &msg.to_role`, `msg.delivered_seats.contains(seat_id)`, and for `MessageAcked` additionally `AckDecl::Answer`, `ack_status == AckStatus::Open`, and `check_answer(pinned_spec, &ack_debt, payload, validators)` passes.

### 11.4 One Batch Grammar for Live, Offline Replay, and `Engine::open_existing` (Lesson 21)

Place one pure module `crates/telar-core/src/case/lib/acks.rs` shared by live `Engine`, `replay_from_store_with`, and `Engine::open_existing`. Unify `Engine::open_existing` (`engine.rs:295`) onto the **same** shared `WorldReducer::replay_entries` verifier used by `replay_from_store_with` (deleting `open_existing`'s separate entry loop) so restart and offline replay enforce identical checks.

- `due_misses(artifacts, table, batch_at: TimestampMs) -> Vec<DueMiss>`: scans cases in `BTreeMap` `CaseId` order, messages in emission order; yields every message with `ack_status == AckStatus::Open`, `effective_ack` having `(within, on_miss)`, `on_miss.action_for(msg.current_attempt) == Some(action)`, and `deadline_at < batch_at` (strict `<`, preserving §10 where a receipt at `== deadline_at` beats the miss).
- `resolve_miss_open_data(msg, case_id, data_map) -> DataMap`: one pure mapper for `MissAction::Open.dataMap` (`$message: id|kind|toRole|case`, `$literal`) used by both live staging and replay verification.
- **Single 4-phase batch grammar (identical in live staging, `replay_from_store_with`, and `Engine::open_existing`):**
  1. **Phase 1 — optional clock header:** `Engine::advance_clock` stages `Fact::ClockAdvanced { at_ms }` at index 0 with `at_ms = JsonInteger::from_i64(now.as_i64())`. (A tick with zero due misses appends `[ClockAdvanced]`, preserving formal property E2.) Replay requires `at_ms.as_i64() == entry.at().as_i64()` and rejects `ClockAdvanced` anywhere after index 0.
  2. **Phase 2 — per-miss due prefix (in `(case_id, message)` order, BEFORE Phase 3):** Compute `due_misses(artifacts, table, batch_at)` once at `batch_at = entry[0].at()`. For each due miss `m` in order:
     - Stage `Fact::AckMissed { case_id: m.case_id, message: m.message, attempt: m.attempt, action: m.action.kind() }`.
     - **Immediately settle `m`'s mandatory effect before advancing to the next due miss or Phase 3:**
       - `MissAction::Redeliver`: `apply_ack_missed` queues `PendingDelivery { case_id, message, seat_id, attempt: m.attempt + 1 }` in `SeatId` order; live **immediately calls `drain_pending_deliveries(&mut staged)` right here**, staging `[ExtensionObserved(hook:send)?, MessageDelivered | MessageWithheld(attempt = m.attempt + 1)]` per queued seat until `pending_deliveries` is empty. Replay consumes those exact delivery entries (and their preceding hook observations) immediately after `AckMissed` and fails with `MISSING_MISS_EFFECT` if any queued delivery is missing, withheld-without-hook, or moved later in the batch.
       - `MissAction::Open { protocol, for_role, data_map }`: immediately stage `Fact::CaseOpened { case_id: next_case_id, protocol, for_role, origin: OpenOrigin::AckMissed { message: m.message, attempt: m.attempt }, data: resolve_miss_open_data(...), links_bounds: true, tracks_deliveries: true }` (preserving T6a's tracked-delivery marker so the opened case's own future messages go through the delivery path). Replay requires that exact `CaseOpened` entry immediately after `AckMissed` and fails with `MISSING_MISS_EFFECT` otherwise.
     - Replay fails with `MISSING_DUE_MISS` if any due miss is omitted from Phase 2, and rejects any extra, duplicate, early, or post-met `AckMissed` anywhere in the batch.
  3. **Phase 3 — host input (absent for `advance_clock`):** The batch's own input fact (`CaseOpened`, `AnswerRecorded`, `MessageRecorded`, `MessageRead`, `MessageAcked`, `SeatBound`, etc.). Because Phase 2 already drained every redelivery and opened every escalation case, Phase 3 sees the settled post-miss `delivered_seats` and `ack_status` identically in live and replay.
  4. **Phase 4 — cascade and trailing deliveries:** `advance_ready_steps` over `batch_touched` (evaluating auto-steps from Phase 2's opened cases and Phase 3's input), `stage_stays`, `drain_pending_deliveries` (for messages emitted in Phase 3 or Phase 4, or late `SeatBound` deliveries), then `verify_table_batch_complete`.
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
| Closed-case immutability stays intact while ack debts stay payable | `closed_case_rejects_state_answer_message_and_cancel_while_accepting_ack_and_read` (PR 2a) |
| T5a refusal precedence on ack debts (`INVALID_ANSWER_SHAPE` before `WRONG_ROLE` before `MESSAGE_NOT_DELIVERED`) | `wrong_role_invalid_ack_payload_returns_invalid_answer_shape_before_wrong_role` (mixed invalid payload + wrong role → `INVALID_ANSWER_SHAPE`, valid payload + wrong role → `WRONG_ROLE`, valid payload + right role + withheld → `MESSAGE_NOT_DELIVERED`, PR 2a) |
| Withheld delivery never satisfies `read` or `ack`; later redelivery that succeeds does; earlier delivery survives later denial | `withheld_seat_refused_until_redelivery_delivers` (PR 2b) |
| Live-written multi-miss & mixed miss+input batches match 4-phase grammar on both `replay_from_store` and `Engine::open_existing`; removing or moving a denial fails both | `overdue_redeliver_before_input_replays_and_moved_denial_fails_both_replay_paths` (PR 2b) |
| Every admitted policy progresses cleanly (`[Open(A), Open(B)]` runs A then B then exhausts; terminal `[Redeliver]` stays payable on attempt 2 then silence) | `policy_open_then_open_and_terminal_redeliver_live_and_replay` (PR 2b) |
| Child non-final state & data updates advance waiting parent while unrelated plugin evaluator is never invoked (nor on clock ticks) | `child_nonfinal_state_and_data_touch_parent_without_calling_unrelated_plugin` and `clock_tick_does_not_call_unrelated_plugin_evaluator` (PR 2b) |
| `ClockAdvanced.at_ms` must equal `Entry::at()` on replay | `clock_advanced_at_ms_mismatch_fails_replay` (PR 2b) |
| Formal explorer & mutant guard (Lesson 19) | Extend `core-formal` explorer with an ack-bearing message + clock advance + closed-case receipt + withheld delivery, and add seeded mutants (skipping a due miss; treating withheld as delivered; omitting parent touch on child state change) caught by `just formal-mutants` (PR 3) |

### 11.7 Revised Vertical PR Plan for PRs 2–4 (Supersedes §7 Rows 2–4; Lesson 22)

Every PR carries live behavior, its shared replay verification (both `replay_from_store_with` and `Engine::open_existing`), and its positive and negative proofs together, staying ≤ 1,000 changed lines:

| PR | Scope | Est. lines | Proof in the same PR |
|---|---|---:|---|
| 1 *(done: `#77`, `#78`)* | Spec/trail schema & facts, `builtin_ack_schema()`, `AnswerShape::ack()`, `UNSUPPORTED` preflight | *(landed)* | Admission, round-trip, replay refusal |
| 2a | `Attempt` → `protocol`, `MissPolicy(NonEmptyVec)` + `action_for(Attempt)`, `RecordedMessage` + `PendingDelivery.attempt`, `queries.rs`/`engine_ops.rs` open vs receipt guards, `admit_answer(DebtSubject)` with T5a refusal order, `record_read` & `MessageAcked`, unified `open_existing` + `replay_from_store` receipt verification | ~750 | Closed-case immutability + ack payment, mixed-error refusal order, withheld `read`/`ack` refusal, and replay tamper tests (undelivered `read`, schema-invalid / wrong-role `ack`) on both replay entry points |
| 2b | `CaseTable.batch_touched` (with direct parent), `case/lib/acks.rs` (`due_misses`, `resolve_miss_open_data`), 4-phase batch grammar (`ClockAdvanced` + per-miss `Redeliver` immediate drain / `Open` with `tracks_deliveries: true`), uniform cursor progression (`[Open, Open]` + `[Redeliver]`), shared replay verification of clock & misses | ~850 | Deadline boundary (`receipt_at_deadline_boundary_live_and_replay`, both halves), `[Open(A), Open(B)]` & `[Redeliver]` live+replay, multi-miss & moved-denial tamper tests on both replay entry points, child non-final state/data parent touch + clock-tick plugin isolation |
| 3 | `core-formal` explorer extension for acks, deadlines, closed-case receipts, withheld redelivery + seeded mutants | ~400 | `just formal` and `just formal-mutants` green with new T9a mutants caught |
| 4 | Scenario loader & matchers (`read`, `answer.message`, `step.bind.message`, ack debts), preflight enables acks, `docs/design/std-ack.md`, `examples/std-ack-parity.json`, scenario & CLI end-to-end suite | ~700 | `telar scenario run` + separate `telar scenario replay`: read ack met, answer ack met on closed case, two misses then silence, withheld read refused |



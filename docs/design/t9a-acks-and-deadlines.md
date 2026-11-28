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

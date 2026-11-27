# T5a Design: Engine Support for the Tracer Bullet (`telar`)

## 1. Goal and Binding Decisions

Extend `telar` above T2 with the exact core and `telar-std` capabilities needed to run all seven Milestone A tracer-bullet scenarios (Guild Stories 1–7) end-to-end in Rust via `telar scenario run` with mandatory restart replay and zero `--allow-unsupported` allowance.

T5a depends on T2 and blocks `telar-guild` T5 (build log L22). Every capability uses core/std vocabulary only (A1), keeps `telar-core` pure and synchronous (A2), preserves A3–A7 (including zero `telar-core -> telar-std` dependency, F15), and keeps QuickJS out of Milestone A (A6).

## 2. Capability Matrix Required by T5 Fixtures

| Category | Constructs Implemented in T5a |
|---|---|
| **Core inputs** | `open` (with `parent`, `forRole`, `scope`), trusted host controls (`bind-seat` [`case` \| `scope` \| `all`], `close-seat`, `role-availability`), `answer` (authenticated `seat`), `message` (authenticated `seat`), `clock`, `cancel` (cascading) |
| **Needs** | `check`, `any`, `answer { roles, shape, variants? }`, `authorization { class }` and `authorization { classFromCaseField, allowedClasses }`, `children { protocol?, condition: "ended" \| "state", state?, allowEmpty }`, `message { messageKind, fromRoles }`, `bound-reached { step }` |
| **Effects (`then`)** | `record-data { mode: "set" \| "append", targetField, fromAnswerField }`, `open-child { protocol, forRole, seatScopeFromField?, dataMap }`, `emit-message { messageKind, toRole, payloadMap? }` |
| **Bounds** | Static per-scope `bound.byField` resolution from pinned `cases` artifact (F9); runtime round tracking; payable `BoundResolution` (`HoldClosing` \| `AbortCase`) from every bounded state including `closing` with open children (F8) |
| **Closure invariant** | Universal `no_open_children` enforced on every `CaseClosed` (live & replay, F17) + atomic cascading parent cancel (F8) |
| **Std validator seam** | Generic `ValueValidator` trait in `telar-core`; `telar-std::brief::BriefValidator` registered at runner boundary under `"telar.std/brief/1"` (F15) |
| **Still `UNSUPPORTED`** | `call-action`, `world-event(source)`, `adopt` / live migration, `world.actions` |

## 3. Data Shapes and Semantics

### Standard `Brief` and Validator Seam (`telar-std::brief`, F15)

`telar-core` never imports `telar-std` and never hardcodes `"telar.std/brief/1"`. `telar-core::protocol` exposes `ValueValidator` + `ValidatorRegistry`; `telar-std::brief` implements `BriefValidator` and registers it at the `telar-scenario` / `telar-cli` runner boundary (`telar_std::register_validators(&mut registry)`). Any spec referencing an unregistered `validator` ID reports `UNSUPPORTED` on preflight.

```rust
// telar-std::brief (pure Rust, zero installation words)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Urgency { Low, Normal, Blocking }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdTypedRef {
    kind: NonEmptyId,       // Any non-empty kind ("case", "project", "repo", "pr", ...)
    id: NonEmptyId,
    title: NonEmptyString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefOption {
    id: NonEmptyId,
    label: NonEmptyString,
    consequence: NonEmptyString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefRecommendation {
    option_id: NonEmptyId,
    reason: NonEmptyString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
    headline: NonEmptyString,
    context: NonEmptyString,
    ask: NonEmptyString,
    options: Vec<BriefOption>, // non-empty, unique option IDs, recommendation.option_id in options
    recommendation: BriefRecommendation,
    evidence: Vec<StdTypedRef>,
    urgency: Urgency,
}
```

`Brief::check` rejects empty `options`, duplicate `options[*].id`, and `recommendation.option_id` absent from `options`.

### Distinct Seat Bindings, Views, and Unified Eligibility Predicate (`telar_core::seat`, F16, F20)

`bind-seat`, `close-seat`, and `role-availability` are **trusted host / scenario-driver control operations** (not unconstrained participant operations).

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeatId(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatBinding {
    Case { case_id: CaseId },
    Scope { scope: String },
    All, // constructible ONLY for roles whose default view is ViewPolicy::All
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewPolicy {
    Lineage { include_predecessor: bool },
    Blind,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatPhase { Active, Closed }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatRecord {
    id: SeatId,
    role: RoleName,
    binding: SeatBinding,
    phase: SeatPhase,
}
```

**Single eligibility predicate (`seat_eligible_for_case`, F16)** — shared identically by debt projection (`seat_debts`) and answer/message admission:

```rust
fn seat_eligible_for_case(seat: &SeatRecord, case: &CaseSnapshot) -> bool {
    if seat.phase != SeatPhase::Active {
        return false;
    }
    match &seat.binding {
        SeatBinding::Case { case_id } => case_id == &case.id,
        SeatBinding::Scope { scope } => case.scope.as_deref() == Some(scope.as_str()),
        SeatBinding::All => true,
    }
}
```

- `SeatBinding::All` is rejected at `bind-seat` if `spec.roles[role].view != ViewPolicy::All` (`ErrorCode::InvalidSeatBinding`), so a `lead` or `chief-of-staff` can never bypass case/scope isolation.
- `CaseOpened` persists both `for_role: Option<RoleName>` and `scope: Option<String>` so restart replay preserves exact routing and eligibility.
- Effective view policy on a case is `protocol.role_views.get(role).unwrap_or(&spec.roles[role])` (F20):
  - `All`: every case in the world.
  - `Blind`: the seat's case and its direct parent (never sibling cases).
  - `Lineage { include_predecessor }`: the seat's case (or all cases matching `SeatBinding::Scope`), ancestor chain, descendant children, plus — when `include_predecessor` is `true` and `protocol.predecessor_field` names an existing `Closed` case — that predecessor's snapshot and trail (cycle-guarded).

### Authorization and Refusal Precedence (`telar_core::case`, F2)

Caller role is derived strictly from `seat.role`. Authorization class comes strictly from the protocol step's declared `NeedSpec::Authorization`:

- **`Fixed(class)`**: static class bound to a typed operation step (for example, `AuthorizeSpend` -> `money`, `RecordNonReservedDecision` -> `decide-as-user`).
- **`FromCaseField { field, allowed }`**: class pinned on the case when an outstanding debt was created (for example, `pendingDecisionClass` recorded by `Ask` on entering `waiting-on-you`). Prose rationale never selects a class.

**Deterministic refusal precedence on `answer(case_id, seat_id, payload)`**:

1. `UNKNOWN_CASE` / `CASE_NOT_OPEN`
2. `UNKNOWN_SEAT` / `SEAT_CLOSED`
3. `SEAT_NOT_ELIGIBLE` (`!seat_eligible_for_case(seat, case)` — identical to debt projection)
4. `INVALID_ANSWER_SHAPE` (payload fails schema, variant, or `ValueValidator` for every outgoing step from `case.state` and for `BoundResolution`)
5. `WRONG_ROLE` (payload shape matches an outgoing step from `case.state`, but `seat.role` is not in that step's `answer.roles`)
6. `BOUND_REACHED` (matched step has reached its pinned `effective_max` for this case)
7. `UNAUTHORIZED_CLASS` (matched step's `authorization` class refuses `seat.role` under current `role_availability`: direct `authorized_roles` fails AND no `delegated_when_away` entry matches an unavailable `for_role`)
8. `OPEN_CHILDREN_REMAIN` / `UNSATISFIED_NEED` (closing step or `children` need is unsatisfied)

Note how precedence order 5 -> 6 -> 7 guarantees that when a protocol step lists `[user, chief-of-staff]` in `answer.roles` for a reserved operation or `ResolveDecision`, a `chief-of-staff` seat reaches step 7 and receives `UNAUTHORIZED_CLASS`, while a `lead` seat submitting `Note` receives `WRONG_ROLE`.

### Per-Scope Pinned Bounds and Payable Limit Resolution (F8, F9)

- **Effective bound resolution (F9)**: When `CaseOpened` creates a case under its pinned `cases` artifact, each bounded step's limit is pinned from `bound.by_field` (looking up `case.data[field]` in `bound.by_field.values`) falling back to `bound.max`. Running cases never consult live config or `roster`.
- **Bound exhaustion and payable resolution (F8)**:
  - Attempting a bounded step whose counter equals `effective_max` is refused (`BOUND_REACHED`) and records `Fact::BoundLimitReached { case_id, step, limit, owner_role: bound.on_limit }` once.
  - `debts(case_id)` immediately exposes a payable `OpenDebt { role: bound.on_limit, shape: "bound-resolution", reason: BoundReached { step, limit } }` — valid from **every** state where a bound can exhaust (including `closing` while an open child prevents `finish`!).
  - `bound.on_limit` resolves the debt by submitting `BoundResolution` (or taking a non-looping exit step such as `begin-close` from `talking`):
    - `BoundResolution::Hold { rationale }`: emits `Fact::BoundResolved { case_id, step, resolution: "hold", rationale }`, clears the `BoundReached` debt, and keeps `step` permanently locked so the loop can never resume (in `closing`, the case then waits cleanly for its children to end and closes via `finish`).
    - `BoundResolution::Abort { reason }`: emits `Fact::BoundResolved { case_id, step, resolution: "abort", rationale: reason }` and atomically runs cascading cancel on the case and all open descendants.

### Universal Closure Invariant, Child Reporting, and Cascading Cancel (F8, F17)

1. **Universal `no_open_children` invariant (F17)**: `Engine` enforces — both live and during replay — that `CaseClosed` can NEVER be emitted while ANY direct child of ANY protocol has `phase == Open || phase == FinalPendingEffects`. Attempting a transition into a `final` state while open children exist is refused (`OPEN_CHILDREN_REMAIN`).
2. **`children` need + `Fact::ChildEnded`**: When `protocol` is omitted on `NeedSpec::Children`, it checks ALL direct children of the case. Whenever a child enters `Closed` or `Cancelled`, the engine emits `Fact::ChildEnded { parent_case_id, child_case_id, protocol, outcome: Closed | Cancelled }` in the same atomic `batch_id` and re-evaluates automatic/child-gated steps on `parent_case_id`.
3. **Normal `open-child` start (F12)**: `open-child` ALWAYS opens the child at its protocol's declared `start` state (auto-running only declared zero-need automatic steps like `open -> talking`). It never overrides `initialState` and never bypasses intermediate debts.
4. **Cascading cancel**: `cancel(case_id, reason)` walks all non-ended descendants post-order, emitting `CaseCancelled` + `ChildEnded { Cancelled }` for every descendant and `CaseCancelled` for `case_id` in one atomic `batch_id`.

## 4. T5a Replay Fact Inventory and Batch Evidence Checks (F18)

All T5a facts extend `telar_core::trail::Fact`, carry `batch_id` and pinned `spec_version` (F4), and pass `StoredEntry::check` (A7):

| Fact Kind | Key Fields | Batch Replay Evidence Check (F18) |
|---|---|---|
| `case-opened` | `case_id, protocol, parent?, for_role?, scope?, data` | Pins `spec_version`; checks `protocol` & `data_schema` |
| `seat-bound` | `seat_id, role, binding` | Checks `role` exists; `All` allowed only if default view is `All` |
| `seat-closed` | `seat_id` | Checks seat was `Active` |
| `role-availability-changed` | `role, available, reason?` | Updates replayed availability map |
| `answer-recorded` | `case_id, seat_id, role, shape, payload` | Checks `seat_eligible_for_case`, `role == seat.role`, and `payload` schema + validator |
| `authorization-recorded` | `case_id, class, by_seat, by_role, on_behalf_of?` | Verifies class policy against `by_role` and replayed `role_availability` |
| `message-recorded` | `case_id, from_seat, from_role, to_role, message_kind, payload, rendered` | Checks message schema, validator, and logic-less template output |
| `case-data-recorded` | `case_id, field, mode, value` | Applies `set`/`append` and re-validates `data_schema` |
| `bound-limit-reached` | `case_id, step, limit, owner_role` | Checks step counter `== limit` |
| `bound-resolved` | `case_id, step, resolution, rationale` | Checks `step` was bound-locked and caller role `== owner_role` |
| `step-taken` | `case_id, step, from, to, visit` | Checks pinned version (F4), legal edge, AND **every need justified by recorded facts in this batch** (`AnswerRecorded`, `AuthorizationRecorded`, `MessageRecorded`, `Children`, `CheckObserved`) — deleting `AuthorizationRecorded` fails with `UnjustifiedTransition`! |
| `case-closed` | `case_id, state` | Checks `state ∈ final` AND **zero open children of any protocol** (F17) |
| `case-cancelled` | `case_id, reason` | Checks not terminal |
| `child-ended` | `parent_case_id, child_case_id, protocol, outcome` | Checks child is `Closed` or `Cancelled` |

## 5. Test Seam (T5a Proofs)

1. **Authorization & refusal precedence matrix (F2)**:
   - Wrong-role (`lead` submitting `Note`) -> `WRONG_ROLE`.
   - `chief-of-staff` submitting `ResolveDecision` on `pendingDecisionClass: "money"` while User is away -> `UNAUTHORIZED_CLASS`.
   - `chief-of-staff` submitting `AuthorizeSpend` (`money`) while User is away -> `UNAUTHORIZED_CLASS`.
   - `chief-of-staff` submitting `RecordNonReservedDecision` while User is present -> `UNAUTHORIZED_CLASS`.
   - `chief-of-staff` submitting `ResolveDecision` on `pendingDecisionClass: "decide-as-user"` while User is away -> succeeds with `AuthorizationRecorded`.
   - Authenticated `user` submitting `ResolveDecision` on `"money"` and `AuthorizeSpend` -> succeeds.
2. **Unified seat scope enforcement (F16)**:
   - Two `Scope`-bound leads (`alpha`, `beta`) + a `Case`-bound lead on another case: wrong-scope and wrong-case seats see zero debts for `$o_beta` AND receive `SEAT_NOT_ELIGIBLE` when submitting answers; `$lead_beta` sees the debt and pays cleanly.
3. **Bound limit in `closing` with open child + per-scope `byField` bounds (F8, F9)**:
   - One spec with `alpha = 2`, `beta = 50`: `alpha` exhausts `reopen-close` while in `closing` with open child `$o1` -> `BOUND_REACHED` -> `chief-of-staff` pays `BoundResolution::Hold` -> `$o1` closes -> parent closes cleanly. Meanwhile `beta` passes exchange 3 without hitting limit.
4. **Universal no-open-child closure invariant + cascading cancel (F8, F17)**:
   - Parent `outcome` refuses `OutcomeResult` (`OPEN_CHILDREN_REMAIN`) while child escalation `conversation` is open; closes once child ends. Conversation closes for zero, closed, and cancelled children; cancelling parent atomically cancels open child.
5. **Batch replay evidence check (F18)**:
   - Tampering a persisted reserved-decision batch by deleting `AuthorizationRecorded` fails `Engine::replay_from_store` with `ReplayError::UnjustifiedTransition`.
6. **Std `Brief` validator seam (F15)**:
   - Runner registers `telar_std::register_validators`; invalid `recommendation.optionId` fails with `INVALID_ANSWER_SHAPE`; `StdTypedRef` accepts arbitrary non-empty `kind` (e.g., `"pr"`); unregistered validator ID returns `UNSUPPORTED`.
7. **Guild Stories 1–7 green end-to-end**:
   - All seven compiled `telar-guild` T5 scenarios pass `telar scenario run` with exit `0`, mandatory restart replay, and zero `--allow-unsupported`.

## 6. Builder Notes

- Exact internal storage layout of `ValidatorRegistry` (e.g., `BTreeMap<String, Box<dyn ValueValidator>>`) and `SeatId` deterministic numbering (`s-000001`) are settled inside T5a with unit tests.
- Exact serialization shape of `BoundResolution` answer payload (`_tag: "Hold" | "Abort"`) is mirrored in `telar-guild` T5 scenarios.
- `telar-std` ships a shared `examples/std-brief-parity.json` fixture (valid Brief with `"pr"` ref + invalid `recommendation.optionId` Brief) consumed by both Rust and TS tests.

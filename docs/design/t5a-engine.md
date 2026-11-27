# T5a Design: Engine Support for the Tracer Bullet (`telar`)

## 1. Goal and Binding Decisions

Extend `telar` above T2 with the exact core and `telar-std` capabilities required to execute all seven Milestone A tracer-bullet scenarios (Guild Stories 1–7) end-to-end in Rust via `telar scenario run` with mandatory SQLite replay and **zero** `--allow-unsupported` allowance.

T5a is a `telar` ticket that depends on T2 and blocks `telar-guild` T5 (build log L22). Every capability introduced here uses core/std vocabulary only (A1), keeps `telar-core` pure and synchronous (A2), preserves A3–A7, and keeps QuickJS out of Milestone A (A6).

Binding decisions implemented:

- **Vertical slice for T5 (build log L22)**: T5 passes green in the pinned Rust `telar` binary with replay and no unsupported allowance.
- **Authenticated seats and unforgeable authorization (`telar-proto#4`, `GLOSSARY.md` Seat/Class, F2)**: Caller role and authorization derive strictly from an authenticated bound `SeatId` — never from payload fields. Reserved classes allow only their owner role and never delegate when away.
- **Standard `Brief` owned by `telar-std` (`telar-proto#28`, decision 60, F15)**: `telar-std::brief` defines `Brief` and `StdTypedRef` and validates `recommendation.option_id ∈ options[*].id` at admission/runtime.
- **Children completion (`allowEmpty` + cancelled children) and cascading cancel (build log L20, F8)**: `children(protocol, condition: "ended", allowEmpty)` matches both `Closed` and `Cancelled` children via `Fact::ChildEnded`; cancelling a parent atomically cancels every open descendant.
- **Bound limit resolution (build log L21, F8)**: When a bounded step reaches `bound.max`, the loop stops and opens an explicit limit-resolution debt on `bound.on_limit`.
- **Views with predecessor context and scoped seat routing (`telar-proto#22`, ADR 0027, F12)**: Seats expose computed views (`lineage`, `blind`, `all`, plus closed `predecessorField` context when enabled) and optional scopes for routing multi-instance roles.

## 2. Complete Capability Matrix Required by T5 Fixtures

Every construct below is parsed by T2 and **executed + replayed** by T5a:

| Category | Constructs Implemented in T5a |
|---|---|
| **Core inputs** | `open` (with `parent`, `forRole`, `scope`), `bind-seat`, `close-seat`, `role-availability`, `answer` (with authenticated `seat`), `message` (with authenticated `seat`), `clock`, `cancel` (cascading) |
| **Needs** | `check`, `any`, `answer { roles, shape, variants? }`, `authorization { class }` and `authorization { classFromAnswerField, allowedClasses }`, `children { protocol, condition: "ended" \| "state", state?, allowEmpty }`, `message { messageKind, fromRoles }` |
| **Effects (`then`)** | `record-data { mode: "set" \| "append", targetField, fromAnswerField }`, `open-child { protocol, forRole, seatScopeFromField?, initialState?, dataMap }`, `emit-message { messageKind, toRole, payloadMap? }` |
| **Bounds** | Runtime round tracking per `(case_id, step_name)` against `bound.max`; stopping the cycle at limit and opening `DebtReason::BoundReached` on `bound.on_limit` |
| **Bindings (`step.bind`)** | `kind: "case"` (filtering by `protocol`, optional `parent`, `forRole`, `scope`, `index`) and `kind: "seat"` (filtering by `role`, `case`, `scope`, `index`) |
| **Expectations** | `result`, `states`, `phases`, `data`, `debts`, `seatDebts`, `views`, `trail`, `world` |
| **Std schemas (`telar-std`)** | `telar.std/brief/1` (including `recommendation.optionId ∈ options[*].id` and unique `options[*].id`) and `telar.std/typed-ref/1` |
| **Still `UNSUPPORTED` in T5a** | `call-action` effects, `world-event(source)`, `adopt` / live migration, `world.actions` execution |

## 3. Data Shapes

### Standard `Brief` and `StdTypedRef` (`telar-std::brief`, F15)

Owned by `telar-std` (pure Rust, zero installation words):

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Urgency {
    Low,
    Normal,
    Blocking,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdTypedRef {
    kind: NonEmptyId,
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
    options: Vec<BriefOption>, // guaranteed non-empty by Brief::check
    recommendation: BriefRecommendation,
    evidence: Vec<StdTypedRef>,
    urgency: Urgency,
}
```

`Brief::check(raw: StoredBrief) -> Result<Brief, BriefError>` enforces:

1. `options` is non-empty (`BriefError::EmptyOptions`).
2. All `options[*].id` values are unique (`BriefError::DuplicateOptionId`).
3. `recommendation.option_id` matches an `id` present in `options` (`BriefError::UnknownRecommendedOption`).

Whenever `telar-core`'s schema validator encounters `TypeSchema::StdRef(StdSchemaId::BriefV1)`, it delegates validation to `Brief::check`, guaranteeing no invalid `Brief` can ever be recorded in an answer or message.

### Authenticated Seats, Scopes, Availability, and Views (`telar_core::seat`)

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeatId(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewPolicy {
    Lineage { include_predecessor: bool },
    Blind,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatPhase {
    Active,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatRecord {
    id: SeatId,
    role: RoleName,
    case_id: Option<CaseId>,
    scope: Option<String>,
    phase: SeatPhase,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleAvailability {
    available: bool,
    reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeatView {
    seat_id: SeatId,
    role: RoleName,
    visible_cases: BTreeMap<CaseId, CaseSnapshot>,
    visible_trail: Vec<Entry>,
    open_debts: Vec<OpenDebt>,
}
```

#### Seat Binding and View Rules

- `Engine::bind_seat(role, case_id, scope)` creates an active `SeatRecord` with deterministic `SeatId` (sequential per-engine counter so replay produces identical IDs) and emits `Fact::SeatBound`.
  - If `case_id` is `Some(c)` and the case is scoped (`scope = Some(s)`), `seat.scope` matches or binds that scope. A role can also be bound to a scope across cases (for example, a project-scoped `lead` seat bound with `case: None, scope: Some("beta")` or bound to a specific case with `scope: Some("beta")`).
- `Engine::close_seat(seat_id)` marks the seat `SeatPhase::Closed` and emits `Fact::SeatClosed`. A closed seat cannot submit answers or messages (`ErrorCode::SeatClosed`).
- `Engine::seat_view(seat_id)` computes what `seat_id` can observe strictly from the persisted case snapshots and trail:
  - `ViewPolicy::All`: every case in the world.
  - `ViewPolicy::Blind`: the seat's case and its direct parent (excluding sibling cases).
  - `ViewPolicy::Lineage { include_predecessor }`: the seat's case, its ancestor chain, its descendant children, and — when `include_predecessor` is `true` and the case's protocol declares `predecessor_field` pointing to an existing `Closed` case ID — that predecessor case snapshot and its trail entries (recursively along closed predecessors, cycle-guarded).
- Rebinding a fresh seat (`$cos2`) after closing `$cos1` computes `seat_view($cos2)` from the trail alone, proving zero hidden in-memory seat state (Story 2 / F12).

### Debts and Scoped Routing (`telar_core::case`)

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebtReason {
    StepNeed { step: StepName },
    BoundReached { step: StepName, limit: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenDebt {
    case_id: CaseId,
    role: RoleName,
    scope: Option<String>,
    shape: SchemaName,
    variants: Vec<String>,
    reason: DebtReason,
}
```

Debts are **purely derived** from each open case's current state, protocol step definitions, case scope, and bound counters (never ad-hoc mutable state):

1. For an open case in state `S` whose `bound_locked_step` is `None`:
   - Every outgoing step from `S` whose `needs` includes `NeedSpec::Answer { roles, shape, variants }` exposes an open debt on `(case_id, role, case.scope, shape, variants)` for each eligible `role`, EXCEPT steps whose `children` need is currently unsatisfied (for example, `closing -> closed` does not create a debt) or steps where a `bound` has already reached `max`.
   - When an open case enters a state where a single role owes a reply (for example, `waiting-on-you` owes `user` a `UserReply`), `debts(case_id)` shows that exact debt; when `user` is away (`available == false`), `chief-of-staff` is eligible for `decide-standard` via `decide-as-user`, while `user` retains the debt on `waiting-on-you` until answered.
2. When a bounded step hits `bound.max`:
   - Attempting the step again is refused (`ErrorCode::BoundReached`) and records `Fact::BoundLimitReached { case_id, step, limit, owner_role: bound.on_limit }` once.
   - `debts(case_id)` exposes `OpenDebt { role: bound.on_limit, shape: "close-request", reason: DebtReason::BoundReached { step, limit } }` until `bound.on_limit` moves the case onto a non-looping exit step (for example, `begin-close`) or cancels the case.
3. **Scoped seat debt projection (`seat_debts(seat_id)`)**:
   - An active seat `(role, case_id, scope)` receives an `OpenDebt` if and only if `debt.role == seat.role`, AND (`seat.case_id` is `None` or `seat.case_id == Some(debt.case_id)`), AND (`debt.scope` is `None` or `debt.scope == seat.scope`).
   - Thus with two project lead seats (`$lead_alpha` with `scope: "alpha"`, `$lead_beta` with `scope: "beta"`), an `outcome` opened with `scope: "beta"` creates an open debt ONLY on `$lead_beta` and zero debts on `$lead_alpha` (Story 3 / F12).

### Authorization Rules (`telar_core::case`, F2)

Every `answer` and `message` input requires an authenticated `seat: SeatId`:

1. Look up `seat_record`: must exist (`ErrorCode::UnknownSeat`) and be `SeatPhase::Active` (`ErrorCode::SeatClosed`).
2. Derive `caller_role = seat_record.role` strictly from `seat_record` — never from any payload field.
3. Check seat binding: if `seat_record.case_id` is `Some(bound_case)`, it must equal `input.case_id`; if `case.scope` is `Some(s)` and `seat_record.scope` is `Some(ss)`, they must match (`ErrorCode::SeatScopeMismatch`).
4. Match candidate outgoing steps from `case.state` whose `NeedSpec::Answer` matches `(caller_role, payload_schema, optional _tag variant)`:
   - Validate `payload` strictly against `shape` (rejecting unknown extra fields and validating `StdRef(BriefV1)` invariants).
   - If the step requires `NeedSpec::Authorization(selector)`:
     - Resolve `class_name`: either `Fixed(c)` or `FromAnswerField { field, allowed }` (where `payload[field]` must be a string in `allowed`).
     - Look up `class_decl = spec.classes[class_name]`.
     - **Direct authorization**: allowed if `class_decl.authorized_roles.contains(caller_role)`.
     - **Delegated-when-away authorization**: allowed if and only if `class_decl.delegated_when_away` contains `{ role: caller_role, for_role }` AND `world.role_availability(for_role).available == false`.
     - Otherwise refuse with `ErrorCode::UnauthorizedClass` (zero trail facts emitted; state unchanged).
   - If authorized, emit `Fact::AuthorizationRecorded { case_id, class: class_name, by_seat: seat_id, by_role: caller_role, on_behalf_of }` alongside `Fact::AnswerRecorded` and `Fact::StepTaken` in one atomic `append_batch`.

### Effects, Child Completion, and Cascading Cancel (`telar_core::case`, F8)

1. **`record-data`**:
   - `mode: "set"` sets `case.data[target_field] = answer_payload[from_answer_field]`.
   - `mode: "append"` appends `answer_payload[from_answer_field]` onto the JSON array `case.data[target_field]`.
   - Re-validates updated `case.data` against `protocol.data_schema` before committing, and emits `Fact::CaseDataRecorded { case_id, field, mode, value }`.
2. **`open-child`**:
   - Validates `protocol` is listed in `parent_protocol.children`.
   - Resolves `dataMap` values from `$field` (parent case data), `$answer` (current answer payload), and `$literal`.
   - Validates child `data` against `child_protocol.data_schema`.
   - Derives child `scope` from `seatScopeFromField` (if declared) in the resolved child data.
   - Opens the child case (`CaseOpened { case_id: child_id, protocol, parent: Some(parent_id), scope, data }`), and if `initialState` is declared and differs from `start`, advances cleanly through its start transition into `initialState` (for example, `open -> talking -> waiting-on-you` when `LeadEscalation` opens an escalation conversation).
   - Auto-evaluates any zero-need automatic steps (such as `conversation`'s `open -> talking`).
3. **`emit-message`**:
   - Resolves `payloadMap` (or answer payload), validates against `spec.messages[message_kind].payload` (including `Brief::check`), renders the logic-less `{{field}}` template, and emits `Fact::MessageRecorded { case_id, from_seat, from_role, to_role, message_kind, payload, rendered }`.
4. **Child completion (`children` need + `Fact::ChildEnded`)**:
   - Whenever any case with `parent: Some(parent_id)` enters `CasePhase::Closed` or `CasePhase::Cancelled`, the engine emits `Fact::ChildEnded { parent_case_id: parent_id, child_case_id, protocol, outcome: ChildEndKind::Closed | ChildEndKind::Cancelled }` inside the **same atomic `append_batch` transaction**, then immediately re-evaluates automatic/child-gated outgoing steps on `parent_id`.
   - `NeedSpec::Children { protocol, condition, state, allow_empty }` evaluates against all direct children of the case with `child.protocol == protocol`:
     - If the child list is empty: returns `allow_empty`.
     - If `condition == ChildrenCondition::Ended`: true iff every child in the list has `phase == Closed || phase == Cancelled`.
     - If `condition == ChildrenCondition::State(expected)`: true iff every child in the list has `state == expected && phase != Cancelled`.
   - Thus a `conversation` in `closing` with `children(protocol: "outcome", condition: "ended", allowEmpty: true)`:
     - Zero children -> advances immediately to `closed`.
     - One open child (`ordered`, `Open`) -> stays in `closing`.
     - Child closes (`closed`, `Closed`) -> `ChildEnded { Closed }` triggers `closing -> closed` automatically.
     - Child cancels (`ordered`, `Cancelled`) -> `ChildEnded { Cancelled }` triggers `closing -> closed` automatically (never stranded!).
5. **Cascading parent cancellation**:
   - `Engine::cancel_case(case_id, reason)` walks all non-ended descendants of `case_id` in depth-first post-order.
   - For each open descendant child, emits `CaseCancelled { case_id: child, reason: format!("parent cancelled: {reason}") }` and `ChildEnded { parent_case_id, child_case_id: child, protocol, outcome: Cancelled }`.
   - Finally emits `CaseCancelled { case_id, reason }` (and `ChildEnded` to `case_id`'s own parent if any).
   - All facts commit in **one atomic `append_batch` transaction** so no child can ever outlive a cancelled parent.

## 4. Complete Replay Fact Inventory (T5a Additions to `telar_core::trail::Fact`)

Every runtime state change emits a typed `Fact` checked via `StoredEntry::check` (A7) and replayed semantically in `Engine::replay_from_store`:

| Fact Kind (`kind` wire string) | Payload Fields | Replay State Transition & Semantic Check |
|---|---|---|
| `case-opened` | `case_id, protocol, parent?, scope?, data` | Creates `CaseSnapshot` in `start` / `Open`; checks protocol & `data_schema` |
| `seat-bound` | `seat_id, role, case_id?, scope?` | Inserts active `SeatRecord`; checks `role` exists and `seat_id` unused |
| `seat-closed` | `seat_id` | Sets `SeatPhase::Closed`; checks seat exists and was `Active` |
| `role-availability-changed` | `role, available, reason?` | Updates `RoleAvailability`; checks `role` exists |
| `answer-recorded` | `case_id, seat_id, role, shape, payload` | Validates seat was `Active`, `role == seat.role`, and `payload` matches `shape` |
| `authorization-recorded` | `case_id, class, by_seat, by_role, on_behalf_of?` | Validates class policy (direct or delegated-when-away matches current availability) |
| `message-recorded` | `case_id, from_seat, from_role, to_role, message_kind, payload, rendered` | Validates message kind, payload schema, and template rendering |
| `case-data-recorded` | `case_id, field, mode, value` | Applies `set` or `append` to `case.data` and re-validates `data_schema` |
| `bound-limit-reached` | `case_id, step, limit, owner_role` | Marks `step` bound-locked for `case_id`; checks round counter `== limit` |
| `check-observed` | `case_id, check, args, ok, hint?` | Records check observation on open case |
| `step-taken` | `case_id, step, from, to, visit` | Validates `(step, from, to)` legal from current state, increments `visit` and step bound counter |
| `case-closed` | `case_id, state` | Sets `CasePhase::Closed`; checks `state == case.state` and `state ∈ protocol.final` |
| `case-cancelled` | `case_id, reason` | Sets `CasePhase::Cancelled`; checks case was not already terminal |
| `child-ended` | `parent_case_id, child_case_id, protocol, outcome` | Marks child ended in parent index; checks child is `Closed` or `Cancelled` |
| `extension-observed` | `namespace, name, input_hash, result` | Restores extension output for replay assertion without calling plugin |

## 5. Test Seam and T5a Proof Scenarios

Every test runs through `telar-scenario` backed by `SqliteTrailStore` with mandatory restart replay:

1. **Authorization & anti-forgery matrix (F2)**:
   - Forged `{ authority: { _tag: "User" } }` or unexpected field on `exchange` -> rejected (`INVALID_ANSWER_SHAPE`).
   - `chief-of-staff` attempting `DecideReserved { reservedClass: "money" }` while User is present OR away -> rejected (`UNAUTHORIZED_CLASS`), state unchanged.
   - `chief-of-staff` attempting `DecideStandard` while User is present -> rejected (`UNAUTHORIZED_CLASS`).
   - `chief-of-staff` executing `DecideStandard` while User is away (`role-availability(user, false)`) -> succeeds, records `AuthorizationRecorded { class: "decide-as-user", by_role: "chief-of-staff", on_behalf_of: "user" }`.
   - Authenticated `user` seat executing `DecideReserved { reservedClass: "money" }` -> succeeds, records `AuthorizationRecorded { class: "money", by_role: "user", on_behalf_of: null }`.
2. **Child completion matrix + cascading cancel (F8)**:
   - Conversation closes with zero child outcomes (`allowEmpty: true`) -> reaches `closed`.
   - Conversation in `closing` with open child -> stays `closing`.
   - Child closes -> `ChildEnded { Closed }` moves parent to `closed`.
   - Child cancels -> `ChildEnded { Cancelled }` moves parent to `closed`.
   - Parent cancelled while child is open -> single atomic batch cancels child (`ChildEnded { Cancelled }`) and parent; child is `Cancelled` with zero open debts.
3. **Bound limit resolution (F8)**:
   - Protocol with `bound: { max: 2, onLimit: "chief-of-staff" }`: two exchanges succeed; third attempt returns `BOUND_REACHED`, emits `BoundLimitReached`, opens limit debt on `chief-of-staff`, and `chief-of-staff` closes the conversation cleanly.
4. **Seat rebind, scoped routing, and predecessor views (F12)**:
   - Two notes recorded -> close `$cos1` -> bind `$cos2` -> `seat_view($cos2)` contains both notes (live and after restart replay).
   - Two scoped lead seats (`alpha`, `beta`) -> `open-child` with `project: "beta"` routes debt ONLY to `$lead_beta` (`seatDebts["$lead_alpha"] == []`).
   - Closed ritual `$r1` with notes/decisions -> `$r2` opened with `previousCase: "$r1"` -> `$r2`'s seat view reads `$r1`'s notes and decisions.
5. **Std `Brief` validation (F15)**:
   - `Brief` whose `recommendation.optionId` is not in `options` is rejected at runtime (`INVALID_ANSWER_SHAPE` / `UnknownRecommendedOption`).
6. **Guild Stories 1–7 end-to-end**:
   - All seven compiled `telar-guild` T5 scenarios execute through `telar scenario run` with exit code `0`, mandatory SQLite replay, and zero `--allow-unsupported` flags.

## 6. What T5a Keeps Out

- No `call-action` / `revert` / `release` execution (Milestone B).
- No `telar-js` / QuickJS execution (A6).
- No live `adopt` / `MigrationData` execution.
- No live LLM seating or network adapters (`seats` are driven deterministically via `bind-seat` + `answer`/`message` inputs).
- No `ack` delivery timers or miss policies (extensible `{ kind: "none" }` subset only).

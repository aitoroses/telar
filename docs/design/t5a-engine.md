# T5a Design: Engine Support for the Tracer Bullet (`telar`)

## 1. Goal and Binding Decisions

Extend `telar` above T2 with the exact core and `telar-std` capabilities needed to run all seven Milestone A tracer-bullet scenarios (Guild Stories 1–7) end-to-end in Rust via `telar scenario run` with mandatory restart replay and zero `--allow-unsupported` allowance.

T5a depends on T2 (and lands onto `telar` `main` together with T4a so the binary pinned by `telar-guild` T5 retains both T4a `--plugin` and T5a engine capabilities) and blocks `telar-guild` T5 (build log L22). Every capability uses core/std vocabulary only (A1), keeps `telar-core` pure and synchronous (A2), preserves A3–A7 (including zero `telar-core -> telar-std` dependency, F15), and keeps QuickJS out of Milestone A (A6).

## 2. Capability Matrix Required by T5 Fixtures

| Category | Constructs Implemented in T5a |
|---|---|
| **Core inputs & scripted seats** | `open` (with `parent`, `forRole`, `scope`), trusted host controls (`bind-seat` [`case` \| `scope` \| `all`], `close-seat`, `role-availability`), `answer` (authenticated `seat`), `message` (authenticated `seat`), `clock`, `cancel` (cascading), and `world.seats` (`scriptedSeatReply`) drained deterministically through `Engine::submit_answer` |
| **Schema numeric bounds** | `TypeSchema::Number` adds optional strict `exclusiveMin` / `exclusiveMax` alongside inclusive `min` / `max` (zero T2 hash change), preserving strict `> 0` fields such as `ApproveSpend.maxUsd` |
| **Needs** | `check`, `any`, `answer { roles, shape, variants? }`, `authorization { class }` and `authorization { classFromCaseField, allowedClasses }`, `children { protocol?, condition: "ended" \| "state", state?, allowEmpty }`, `message { messageKind, fromRoles }`, `bound-reached { step }` (names a declared bounded step; the engine resolves that step's admitted `BoundKey`, whether inline or `step.bound.ref`, with no second reference form) |
| **Effects (`then`)** | `record-data { mode: "set" \| "append", targetField, fromAnswerField \| value \| valueMap }`, `open-child { protocol, forRole, seatScopeFromField?, dataMap }`, `emit-message { messageKind, toRole, payloadMap? }` |
| **Debts** | Single admitted `OpenDebt` per `(case_id, role)` backed by one declared answer union per state/role (F21); identical model for enumeration and answer payment |
| **Bounds** | Both inline per-step `bound` and shared protocol-level `protocol.bounds` (`step.bound: { ref }`) with static per-scope `bound.byField` resolution from pinned `cases` artifact (F9); one counter per `BoundKey` (`Inline(StepName)` \| `Shared(BoundName)`); payable `BoundResolution` (`Hold` \| `Abort`) from every bounded state including `closing` with open children (F8) |
| **Closure invariant** | Universal `no_open_children` enforced on every `CaseClosed` (live & replay, F17) + atomic cascading parent cancel (F8) |
| **Std validator seam** | Generic `ValueValidator` trait in `telar-core`; `telar-std::brief::BriefValidator` registered at runner boundary under `"telar.std/brief/1"` (F15) |
| **Still `UNSUPPORTED`** | `call-action`, `world-event(source)`, `adopt` / live migration, `world.actions`, `world.checks`, `world.extensions` |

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

`bind-seat`, `close-seat`, and `role-availability` are trusted host / scenario-driver control operations (not unconstrained participant operations).

```rust
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeatId(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatBinding {
    Case { case_id: CaseId },
    Scope { scope: NonEmptyString },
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

- `SeatBinding::All` is rejected at `bind-seat` if `spec.roles[role].view != ViewPolicy::All` (`ErrorCode::InvalidSeatBinding`).
- `CaseOpened` persists both `for_role: Option<RoleName>` and `scope: Option<String>` so restart replay preserves exact routing and eligibility.
- Effective view policy on a case is `protocol.role_views.get(role).unwrap_or(&spec.roles[role])` (F20): `All` sees all cases; `Blind` sees case + direct parent; `Lineage { include_predecessor }` sees case (or scope-matched cases), ancestors, descendants, and closed `predecessor_field` chain when enabled.

### Single Debt Per `(case, role)` With Declared Answer Unions (`telar_core::case`, F21)

Enumeration (`debts`, `seat_debts`) and payment (`answer`) use the **exact same admitted model**:

1. **Admission invariant (`SpecProblem::AmbiguousRoleDebtShape`)**: For every `(protocol, state, role)`, all outgoing `NeedSpec::Answer` steps from `state` whose `roles` include `role` MUST share ONE declared `shape` (a struct or tagged union schema) and select mutually disjoint `variants` (when `shape` is a union). No state can expose two competing `shape` names for the same role on the same case.
2. **Exact debt enumeration (`debts(case_id)`)**:
   - If a bounded step is exhausted and awaiting `BoundResolution`, `debts(case_id)` emits ONE debt for `bound.on_limit`: `{ shape: "bound-resolution", variants: ["Abort", "Hold"], reason: BoundReached { step, limit } }`.
   - Otherwise, for each `role` with at least one reachable outgoing `NeedSpec::Answer` step from `case.state` (excluding steps whose `children` need is unsatisfied or whose `bound` is locked), `debts(case_id)` emits ONE `OpenDebt`:
     - `shape`: the unique declared answer union/struct name for `(state, role)`.
     - `variants`: sorted union of the `variants` across all currently reachable outgoing steps for `(state, role)`.
     - Example (`waiting-on-you`): `debts["$c"]["user"]` is ONE debt `{ shape: "waiting-on-you-answer", variants: ["ResolveDecision", "UserReply"] }`.
   - Paying ANY legitimate variant in that debt (`UserReply` OR `ResolveDecision`) takes its matching step out of `waiting-on-you` and **discharges the entire `waiting-on-you-answer` debt** for `user`.
3. **Scoped seat projection (`seat_debts(seat_id)`)**: emits every `OpenDebt` for cases where `seat_eligible_for_case(seat, case)` AND `debt.role == seat.role`.

### Case-Open Data Admission (`openData` vs `engineManagedFields`, F2)

Protocols declare which fields callers may initialize (`openData`) versus fields owned strictly by engine effects (`engineManagedFields`, each with optional `default` and `allowFromParentEffect: bool`). `Fact::CaseOpened` distinguishes standalone opens from checked child effects via `OpenOrigin`:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenOrigin {
    External,
    ChildEffect { parent_case_id: CaseId, parent_step: StepName },
}
```

- **Standalone `open` (`OpenOrigin::External`)**:
  1. Validates caller `data` strictly against `protocol.open_data` (when declared) and rejects ANY key listed in `protocol.engine_managed_fields` (`ErrorCode::ForbiddenInitialField`, zero facts written).
  2. Initializes every `engine_managed_fields` entry with a declared `default` (for example, `decisions: []`, `governingDecisions: []`), leaving entries without a default (`pendingOperation`, `pendingDecisionClass`, `escalationQuestion`) absent, then validates the complete object against `protocol.data_schema`.
- **Checked `open-child` effect (`OpenOrigin::ChildEffect`)**:
  1. Evaluates `dataMap` strictly from the parent transition's declared `open-child` effect (`$field`, `$answer`, `$literal`).
  2. Rejects any `engine_managed_fields` key whose `allowFromParentEffect` is not `true` (so `governingDecisions` and `escalationQuestion` are legal from a checked parent effect, whereas `decisions`, `pendingOperation`, and `pendingDecisionClass` can never be seeded even by `open-child`).
  3. Emits `CaseOpened { ..., parent: Some(parent_case_id), origin: ChildEffect { parent_case_id, parent_step }, data }` inside the parent transition's causal `batch_id`.

### Authorization and Refusal Precedence (`telar_core::case`, F2)

Caller role is derived strictly from `seat.role`. Authorization class comes strictly from the protocol step's declared `NeedSpec::Authorization`:

- **`Fixed(class)`**: static class bound to a typed operation step (for example, `DecideSpend` -> `money`).
- **`FromCaseField { field, allowed }`**: class pinned on the case by the installation's protocol step when creating the pending debt (for example, `AskSpend` writes `pendingDecisionClass = $literal("money")`). Neither the asker nor the answerer chooses a class in prose.

**Deterministic refusal precedence on `answer(case_id, seat_id, payload)`**:

1. `UNKNOWN_CASE` / `CASE_NOT_OPEN`
2. `UNKNOWN_SEAT` / `SEAT_CLOSED`
3. `SEAT_NOT_ELIGIBLE` (`!seat_eligible_for_case(seat, case)`)
4. `INVALID_ANSWER_SHAPE` (payload fails schema, variant, or `ValueValidator` for every outgoing step from `case.state` and for `BoundResolution`)
5. `WRONG_ROLE` (payload shape/variant matches an outgoing step from `case.state`, but `seat.role` is not in that step's `answer.roles`)
6. `BOUND_REACHED` (matched step has reached its pinned `effective_max` for this case)
7. `UNAUTHORIZED_CLASS` (matched step's `authorization` class refuses `seat.role` under current `role_availability`)
8. `OPEN_CHILDREN_REMAIN` / `UNSATISFIED_NEED`

### Per-Scope Pinned Bounds, Shared Budgets, Payable Limit Resolution, Closure Guard, Effects, and Scripted Seats (F8, F9, F12, F17)

- **Shared protocol-level bounds & effective bound resolution (F9):** A protocol may declare named budgets in optional `protocol.bounds: Record<BoundName, BoundDecl>`, and any step may reference either an inline `boundDecl` (`BoundKey::Inline(StepName)`) or `{ "ref": "<boundName>" }` (`BoundKey::Shared(BoundName)`). `CaseOpened` resolves each declared `BoundKey`'s limit from `bound.by_field` (`case.data[field]`) falling back to `bound.max`, strictly from the pinned `cases` artifact. Every step referencing the same `BoundKey::Shared(name)` increments and checks the **same** case counter.
- **Bound exhaustion and payable resolution (F8):** Exhausting a bound (`count == effective_max`) refuses any step sharing that `BoundKey` with `BOUND_REACHED` before executing its effects, emits `Fact::BoundLimitReached { case_id, bound, step, limit, owner_role }`, and exposes `BoundResolution` (`Hold` | `Abort`) to `bound.on_limit` from every bounded state including `closing` with open children. `Hold` emits `Fact::BoundResolved { case_id, bound, step, resolution: Hold, note }`, clears the `BoundReached` debt, and permanently locks that `BoundKey` (all steps sharing it) while leaving unbounded exit and closure transitions (such as `waiting-on-you` exits, `begin-close`, and `finish`) payable so the case can still reach a non-abort `closed` state once children end; `Abort` emits `Fact::BoundResolved { ..., resolution: Abort, note }` and cascades cancel atomically.
- **Universal `no_open_children` closure invariant (F17):** `Engine` refuses `CaseClosed` (live and replay) whenever ANY direct child of ANY protocol is `Open` or `FinalPendingEffects` (`OPEN_CHILDREN_REMAIN`). Omitting `protocol` on `NeedSpec::Children` checks all child protocols.
- **`record-data`:** supports `fromAnswerField`, `value: ArgValue` (`$field` | `$answer` | `$literal`), or `valueMap: Record<string, ArgValue>` (building structured case/decision objects from admitted fields/answers/literals without expression syntax).
- **`open-child` (F12):** always opens at the child protocol's declared `start` state (auto-running only zero-need automatic steps) using strictly legal `argValue` bindings in `dataMap`.
- **`emit-message`, `MessageOrigin`, & deterministic `ParsedTemplate` rendering:** `Fact::MessageRecorded` distinguishes direct seat messages (`MessageOrigin::DirectSeat { from_seat }`, with `from_role: Some(from_seat.role)`) from declared step effects (`MessageOrigin::StepEffect { step }`), mirroring `OpenOrigin` on `CaseOpened`. Both live execution and `PendingStepEffects` replay recomputation derive a `StepEffect` message's `from_role: Option<RoleName>` through one shared deterministic helper `derive_step_effect_from_role(batch_answer, batch_message, case.for_role)` (causal `BatchAnswer.role`, else causal `BatchMessage.from_role`, else `case.for_role`). `ParsedTemplate::render` interpolates each declared `{{field}}` placeholder deterministically: strings verbatim, numbers/booleans as JSON scalars, and structured values (objects/arrays such as `{{brief}}`) via RFC 8785 `canonicalize_json` (matching TS `parseLogicLessTemplate`).
- **Cascading cancel:** `cancel(case_id, reason)` cancels all non-ended descendants post-order and `case_id` in one atomic `batch_id`.
- **Scripted seats (`world.seats`, runner-only):** `telar-scenario::loader` decodes `world.seats` into `BTreeMap<RoleName, Vec<ScriptedSeatReply>>` (`{ on_case?, on_shape?, payload }`), validating every role against `spec.roles`, every `on_shape` against `spec.schemas` (or `"bound-resolution"`), and every `on_case` alias against aliases bound in the scenario. After each successful explicit step (not expecting an error), the runner runs a bounded deterministic drain loop: iterating active seats in `SeatId` order and each seat's `seat_debts` in `CaseId` order, it selects the first unconsumed reply for `seat.role` whose optional `on_case` and `on_shape` filters match, marks it consumed, and submits `payload` through `Engine::submit_answer(case_id, seat_id, payload)` (exact same eligibility, refusal precedence, schema/validator, authorization, and trail persistence path; any engine refusal fails the scenario). Mandatory restart replay reads solely from the SQLite trail and never consults `world.seats`.

## 4. T5a Replay Fact Inventory and Per-Visit + Causal Batch Evidence (F18)

All 10 T5a facts extend `telar_core::trail::Fact` (alongside T2's 5 facts and T4a's `ExtensionObserved`), carry `batch_id` and pinned `spec_version` (F4), and pass `StoredEntry::check` (A7) with exact nullable `case_id` enforcement (`self.case_id.as_deref() == fact.case_id().map(CaseId::as_str)`). Replay reuses **T2's exact per-visit evidence reducer** for check needs and verifies exact causal matching plus deterministic effect recomputation (`PendingStepEffects`) inside the shared `WorldReducer`:

| Fact Kind | `case_id` column | Key Fields | Replay Evidence & Causal Check (F18) |
|---|---|---|---|
| `case-opened` | `Some(case_id)` | `case_id, protocol, parent?, for_role?, scope?, origin, data` | Pins `spec_version`; checks `protocol` & `data_schema`; if `origin == External`, verifies every `engine_managed_fields` entry equals its declared `default` (or is absent) (`ReplayError::ForbiddenInitialField`); if `origin == ChildEffect { parent_case_id, parent_step }`, MUST pop and equal the head of `PendingStepEffects` (`parent`, `protocol`, `for_role`, `scope`, and exact recomputed `data`, else `ReplayError::UnjustifiedChildOpen`) |
| `seat-bound` | `Some(case_id)` for `Case`; `None` for `Scope`/`All` | `seat_id, role, binding` | Checks `role` exists; `All` allowed only if default view is `All`; rejects duplicate `seat_id` |
| `seat-closed` | `None` | `seat_id` | Checks seat was `Active` |
| `role-availability-changed` | `None` | `role, available, reason?` | Checks `role` exists; updates replayed availability map |
| `answer-recorded` | `Some(case_id)` | `case_id, seat_id, role, shape, payload` | Checks `seat_eligible_for_case`, `role == seat.role`, and `payload` schema + validator (or built-in `BoundResolution` when `shape == "bound-resolution"`); registers active `BatchAnswer` on `case_id` (consumed by a subsequent `StepTaken` or `BoundResolved` in the same batch) |
| `authorization-recorded` | `Some(case_id)` | `case_id, class, by_seat, by_role, on_behalf_of?` | Checks `by_seat` is eligible on `case_id` with `by_role == seat.role`, verifies `authorize_seat` policy against replayed `role_availability` including exact `on_behalf_of`, and registers active `BatchAuthorization` bound to `case_id` (must match the batch's `BatchAnswer` seat/role and be consumed by `StepTaken` in the same batch, else `ReplayError::UnjustifiedAuthorization` / `OrphanBatchEvidence`) |
| `message-recorded` | `Some(case_id)` | `case_id, origin, from_role?, to_role, message_kind, payload, rendered` | If `origin == DirectSeat { from_seat }`: checks `seat_eligible_for_case(from_seat, case)`, `from_role == Some(from_seat.role)`, `payload` schema + validator, and exact `ParsedTemplate` rendering, registering `BatchMessage` for a `NeedSpec::Message` step. If `origin == StepEffect { step }`: MUST pop and match the **full** recomputed `Fact::MessageRecorded` at the head of `PendingStepEffects` (`case_id`, exact `origin: StepEffect { step }`, `from_role` from `derive_step_effect_from_role`, `to_role`, `message_kind`, `payload`, and `rendered`, else `ReplayError::UnjustifiedEffect`) |
| `case-data-recorded` | `Some(case_id)` | `case_id, field, mode, value` | MUST pop and equal the head of `PendingStepEffects` (`case_id`, `field`, `mode`, and exact recomputed `value` from the authorized step's declared `RecordData` effect over pre-step `case.data` + causal `BatchAnswer`, else `ReplayError::UnjustifiedEffect`), then applies `set`/`append` and revalidates `data_schema` |
| `bound-limit-reached` | `Some(case_id)` | `case_id, bound, step, limit, owner_role` | Checks `bound` counter `== limit`, `step` binds to `bound`, and `owner_role == bound.on_limit` |
| `bound-resolved` | `Some(case_id)` | `case_id, bound, step, resolution, note` | Checks `bound` was bound-locked and consumes the causal batch's `BatchAnswer` on `case_id`, verifying `answer.role == owner_role`, `answer.shape == "bound-resolution"`, and exact `(resolution, note)` equality with the decoded `BoundResolution` payload (BN4) |
| `check-observed` | `Some(case_id)` | `case_id, check, args, ok, hint?` | Updates the case's **per-visit latest matching check observation** (exact T2 reducer; survives across batches within the same `visit`) |
| `step-taken` | `Some(case_id)` | `case_id, step, from, to, visit` | Checks pinned version (F4), legal edge, bound counter `< effective_max`, AND every need: `Check`/`Any` checked against the **per-visit check reducer**; `Answer` consumes active `BatchAnswer` checking `role`, `shape`, and `variants`; `Authorization` consumes active `BatchAuthorization` checking `by_seat == answer.seat_id`, `by_role == answer.role`, resolved `class`, and `on_behalf_of`; `Message` consumes active `BatchMessage` (`DirectSeat`); `Children` checked against current replayed child phases. Immediately recomputes `step.then` in declaration order into `PendingStepEffects`. Missing evidence fails with `ReplayError::UnjustifiedTransition`. |
| `case-closed` | `Some(case_id)` | `case_id, state` | Checks `PendingStepEffects` empty for `case_id`, `state ∈ final`, AND zero open children of any protocol (F17) |
| `case-cancelled` | `Some(case_id)` | `case_id, reason` | Checks not terminal |
| `child-ended` | `Some(parent_case_id)` | `parent_case_id, child_case_id, protocol, outcome` | Checks child belongs to `parent_case_id` and is `Closed` or `Cancelled` matching `outcome` |

At every batch boundary and EOF, `verify_batch_complete` additionally requires `PendingStepEffects` to be empty (`ReplayError::IncompleteBatchPendingEffects`) and rejects any unconsumed `BatchAnswer` or `BatchAuthorization` (`ReplayError::OrphanBatchEvidence`).

## 5. Test Seam (T5a Proofs)

1. **Authorization, open-data guard, & refusal precedence matrix (F2)**:
   - Standalone `open` on `conversation` supplying `decisions` (forged `ApproveSpend` approval) or `pendingOperation`/`pendingDecisionClass` -> refused (`FORBIDDEN_INITIAL_FIELD`), zero facts emitted.
   - Standalone `open` on `outcome` supplying `governingDecisions` -> refused (`FORBIDDEN_INITIAL_FIELD`), zero facts emitted.
   - Replay tamper tests: persisted `CaseOpened { origin: External }` containing a seeded decision fails with `ReplayError::ForbiddenInitialField`; persisted `CaseOpened { origin: ChildEffect }` without a matching causal parent `StepTaken` fails with `ReplayError::UnjustifiedChildOpen`.
   - Wrong-role (`WRONG_ROLE`), reserved operation routed via delegated choice (`INVALID_ANSWER_SHAPE`), delegated `ResolveDecision` on a `money`-derived pending debt while away (`UNAUTHORIZED_CLASS`), direct `DecideSpend` while away (`UNAUTHORIZED_CLASS`), delegated `ResolveDecision` on a `decide-as-user`-derived debt while away (succeeds), and authenticated `user` resolving `money` (succeeds).
2. **Unified debt enumeration and discharge proof (F21)**: in `waiting-on-you`, assert `debts["$c"]["user"]` is ONE exact debt `{ shape: "waiting-on-you-answer", variants: ["ResolveDecision", "UserReply"] }`; prove paying `UserReply` discharges the debt cleanly on conversation A and paying `ResolveDecision` discharges the debt cleanly on conversation B.
3. **Unified seat scope enforcement (F16)**: wrong-scope and wrong-case lead seats see zero debts for `$o_beta` AND receive `SEAT_NOT_ELIGIBLE` when submitting answers; `$lead_beta` sees the debt and pays cleanly.
4. **Shared-budget bound limit across mixed variants + non-abort completion at the limit + per-scope `byField` bounds (F8, F9)**: `alpha = 2` spends unit 1 on `order-outcome` (seeding child `$o1` before exhaustion), spends unit 2 on `ask-non-reserved` (entering `waiting-on-you` at `2/2`), exits `waiting-on-you` freely via `user-answers` at `2/2`, enters `closing` freely via `begin-close`, then attempts `reopen-close` in `closing` with open child `$o1` -> `BOUND_REACHED` -> `chief-of-staff` pays `BoundResolution::Hold` -> child `$o1` closes -> parent finishes cleanly to `closed` without abort; a second `alpha = 2` case spends unit 1 on `exchange` and unit 2 on `ask-non-reserved`, exits `waiting-on-you` freely via `resolve-pending-decision`, hits `BOUND_REACHED` on the next `exchange` -> `Hold` -> `begin-close` -> `finish` -> `closed`; `beta = 50` passes exchange 3.
5. **Universal no-open-child closure guard + cascading cancel (F8, F17)**: parent `outcome` refuses `OutcomeResult` (`OPEN_CHILDREN_REMAIN`) while child escalation `conversation` is open; closes once child ends.
6. **Per-visit check reducer + causal-batch replay & effect-recomputation tests (F18)**:
   - **Positive split-conjunction test**: T2-style step requiring BOTH `release.ci-green` AND `release.health-ok`, observed across two separate inputs/batches on the same `visit` -> advances and passes mandatory restart replay under the T5a binary.
   - **Negative causal tamper tests**:
     - Deleting `AuthorizationRecorded` from a persisted reserved-decision batch fails replay (`ReplayError::UnjustifiedTransition`).
     - Replacing a `CaseDataRecorded` value with a different schema-valid outcome (for example, changing a recorded `ResolveDecision` from `"reject"` to `"approve"`) fails replay (`ReplayError::UnjustifiedEffect`).
     - Mismatching `AuthorizationRecorded` (`by_seat`/`by_role`/`on_behalf_of` disagreeing with the causal `AnswerRecorded`, despite valid shape) fails replay (`ReplayError::UnjustifiedAuthorization`).
     - Spoofing a `MessageRecorded { origin: StepEffect }` with altered schema-valid payload/rendered text, mutating **only** its provenance (`origin.step` or `from_role` on an otherwise valid `ask-brief` row), or omitting a declared effect after `StepTaken` fails replay (`ReplayError::UnjustifiedEffect` / `ReplayError::IncompleteBatchPendingEffects`).
     - Altering `BoundResolved.resolution` or `note` relative to the causal `AnswerRecorded` fails replay.
7. **Std `Brief` validator seam & strict numeric bounds (F15)**: runner registers `telar_std::register_validators` for both `scenario run` and `scenario replay`; invalid `recommendation.optionId` fails; `StdTypedRef { kind: "pr", ... }` succeeds; unregistered validator ID returns `UNSUPPORTED`; `TypeSchema::Number { exclusiveMin: 0 }` rejects `0` and accepts smallest positive float.
8. **Scripted seats (`world.seats`, PR 7)**: positive scenario driving active seats via `world.seats` (`onCase`/`onShape` filters + chained reply) passes live execution and mandatory script-free restart replay (`telar scenario replay` produces identical snapshots without consulting `world.seats`); negative scenarios with unknown role in `world.seats` fail admission and invalid/unauthorized scripted payloads fail execution loudly.
9. **Guild Stories 1–7 green end-to-end**: all seven compiled `telar-guild` T5 scenarios pass `telar scenario run` with exit `0`, mandatory restart replay, and zero `--allow-unsupported`.

## 6. Builder Notes

- **BN4:** Test that the bound-resolution answer's recorded seat and role are available on replay. `BoundResolved` carries no separate caller field; replay reuses and payload-matches the authenticated `AnswerRecorded` fact in the same causal `batch_id` rather than duplicating authority fields.
- **N7 (`bound-resolution` scope, signed `binding.index`, non-hardcoded fact count):** Define the `bound-resolution` schema branch strictly as the built-in answer contract for `shape: "bound-resolution"` without reserving `_tag: "Hold"` or `"Abort"` globally for unrelated installation-defined answer shapes. Keep `binding.index` signed (`i64`, default `-1` per `telar.scenario.v1.schema.json`) via `json_integer_i64`. Do not hard-code a 15-fact total in code or assertions, since T4a adds `Fact::ExtensionObserved` alongside T2's 5 facts and T5a's 10 facts.
- **T2 `bind-seat` compatibility note:** `t2-minimal-engine.md` remains pinned at `032f883` for the T2 builder. The `bind-seat` discriminated `binding: "case" | "scope" | "all"` shape lands with T5a; note the shape change in unsupported-input diagnostics (it affects only constructs T2 reports `UNSUPPORTED`, never executable T2 fixtures).
- `telar-std` ships shared `docs/design/examples/std-brief-parity.json` (valid Brief with `"pr"` ref + invalid `recommendation.optionId` Brief) and `docs/design/examples/bound-resolution-parity.json` fixtures consumed by both Rust and TS tests.

## 7. Boundaries

Every outside input crosses one decode and admission path backed by one source of truth, with a conformance test covering every published shape.

| Boundary | Outside data | Single source of truth | Single decode path | Conformance test |
|---|---|---|---|---|
| **Installation spec (`telar.spec/1` profile `m1`)** | Spec JSON admitted by `StoredInstallationSpec::admit()` | Published `docs/design/telar.spec.v1.schema.json` (shape, including OQ1 `children` `oneOf`, `TypeSchema::Number` `exclusiveMin`/`exclusiveMax`, and `protocol.bounds` / `step.bound.ref`) + `admit_verify.rs` (cross-reference semantics) | `parse_strict_json` -> `validate_json_schema` -> `#[serde(deny_unknown_fields)]` `Raw*` structs -> `admit_verify` checking T5a semantics once at admission (`openData` disjoint from `engineManagedFields` and subset of `protocol.data`; `engineManagedFields[*].default` matches field `TypeSchema`; `predecessorField` is a string field; one `shape` and disjoint `variants` per `(protocol, state, role)` via `AmbiguousRoleDebtShape`; `FromCaseField` field and classes exist; `RecordData` / `OpenChild` / `EmitMessage` targets and `allowFromParentEffect` rules hold; logic-less `MessageDecl.template` placeholders exist in `payload`; `bound.byField.field` is a string field; `step.bound.ref` names a declared `protocol.bounds` key; every cycle passes a bounded step; `bound-reached.step` names a declared bounded step — resolving its admitted `BoundKey`, whether inline or `step.bound.ref`, never a bare `protocol.bounds` key; `children { condition: "state" }` declares a valid child state). | Full-surface spec admission test routing every `needDecl`, `effectDecl`, `boundDecl` (inline + `protocol.bounds`/`ref` + `byField`), `TypeSchema::Number` (`min`/`max`/`exclusiveMin`/`exclusiveMax`), `openData`/`engineManagedFields`, `roleViews`, `messageDecl`, `classDecl.delegatedWhenAway`, and `validator` branch from `telar.spec.v1.schema.json` through `StoredInstallationSpec::admit()`, plus one negative test per semantic invariant (including rejecting a bare `protocol.bounds` key in `bound-reached.step`). |
| **Scenario inputs, scripted seats, & expectations (`telar.scenario/1`)** | `bind-seat` (`case`/`scope`/`all`), `close-seat`, `role-availability`, `answer`, `message`, `open` (`parent`/`forRole`/`scope`), `step.bind`, `world.seats` (`scriptedSeatReply`), and `expect.{debts, seatDebts, views}` | Published `docs/design/telar.scenario.v1.schema.json` embedded in `telar-scenario::loader` | `load_scenario_from_str` validates once against the embedded schema, decodes all integer fields (`binding.index` as signed `i64` with default `-1` via `json_integer_i64`; counts and `advanceMs` via `json_integer_u64`), validates alias/role/protocol/message/`world.seats` references, and produces typed `ScenarioInput`, `ScriptedSeatReply`, and `StepExpect` values. The executor never reads raw scenario JSON. | Loader conformance test routing every `coreInput`, every `bindSeatInput` branch, `world.seats`, `step.bind` (`case` and `seat`, including negative and positive `index`), and every `expect.{debts, seatDebts, views}` field through `load_scenario_from_str`, plus negative tests for unbound aliases and unknown roles/message kinds. |
| **Runtime payloads (`open`, `answer`, `message`, scripted replies) & `telar-std` `Brief` seam** | Dynamic JSON maps submitted to `Engine::open_case`, `Engine::submit_answer` (explicit or scripted-seat), `Engine::send_message` | Pinned `InstallationSpec` `TypeSchema` definitions (with strict `exclusiveMin`/`exclusiveMax`) + `ValidatorRegistry` (`telar-std::brief::BriefValidator` under `"telar.std/brief/1"`) + built-in `BoundResolution` contract | `open_case` calls `admit_external_open_data` (rejects `engineManagedFields`, validates `openData`, fills defaults, validates `protocol.data`); `submit_answer` validates once against the matched step's `TypeSchema` + `ValidatorRegistry` (or `BoundResolution` strict `#[serde(deny_unknown_fields)]` decode solely when answering a `bound-resolution` debt, without reserving `Hold`/`Abort` globally); `send_message` validates against `message_decl.payload` + `ValidatorRegistry` and renders via compiled `ParsedTemplate`. `Brief::from_value` is the sole Brief parser in `telar-std`. | Shared `docs/design/examples/std-brief-parity.json` and `bound-resolution-parity.json` fixtures exercised through `telar-std::brief::BriefValidator` and `Engine::submit_answer`, plus `exclusiveMin` (`0` vs smallest positive float), open-data, refusal-precedence, scripted-seat, and message-rendering tests. |
| **Trail replay (all T5a `Fact` variants alongside T2/T4a)** | SQLite `facts` rows read during mandatory replay and `telar scenario replay` | `telar_core::trail::Fact` + `StoredEntry::check` (Rule A7) feeding the single `WorldReducer` shared by live `Engine` and `replay_from_store` (ADR 0024) | `SqliteTrailStore` (`parse_strict_json`) -> `StoredEntry::check` (`#[serde(deny_unknown_fields)]` payload structs, exact nullable `case_id` match against `Fact::case_id() -> Option<&CaseId>`, shared `json_integer_u64` conversion for `BoundLimit` and `visit`, `NonEmptyString` checks) -> `Entry::from_engine` (`pub(crate)`, locked by `trybuild`) -> `WorldReducer::apply_entry` verifying pinned `spec_version`, `OpenOrigin::External` vs `ChildEffect`, `MessageOrigin::DirectSeat` vs `StepEffect` (full emitted-fact match including `origin.step` and `derive_step_effect_from_role`), exact `BatchAnswer`/`BatchAuthorization`/`BatchMessage` matching, `PendingStepEffects` recomputation, `BoundResolved` payload parity, per-visit check evidence, `no_open_children`, and `verify_batch_complete`. | SQLite round-trip test persisting and replaying all persisted `Fact` variants (including non-case facts with `case_id: NULL`), positive split-conjunction check replay test, script-free replay of `world.seats` trails, and negative causal tamper tests (forged `External` engine-managed field, orphan `ChildEffect`, altered `CaseDataRecorded` value, mismatched `AuthorizationRecorded`, spoofed `MessageRecorded` payload or provenance-only `origin.step`/`from_role` mutation, dropped effect, wrong-role/mismatched `BoundResolved`, `CaseClosed` with open child). |

## 8. Invariants as Types

Core and `telar-std` types make invalid authority, invalid open data, competing debt shapes, forged effects, and unvalidated values unrepresentable:

| Type | Owner | Invariants enforced at construction | Unrepresentable failure class |
|---|---|---|---|
| `NonEmptyString(String)` | `telar-core::protocol` | Non-empty string (`!s.is_empty()`), private inner field (landed in PR 1 ahead of `telar-std::brief`) | Empty cancel reasons, empty rationales, empty scopes, or empty Brief text accepted live and rejected on replay |
| `BoundKey` & `BoundLimit(NonZeroU64)` | `telar-core::protocol` / `telar-core::case` | `BoundKey::Inline(StepName) \| BoundKey::Shared(BoundName)`; `BoundLimit` is non-zero `u64` parsed via `json_integer_u64`; resolved once per case on `CaseOpened` from `bound.by_field` or `bound.max` into `EffectiveBounds` | Independent per-edge counters drifting from one shared conversation budget, zero bounds, or mid-case bound drift |
| `SeatBinding` & `ValidatedSeatBinding` | `telar-core::seat` | Closed enum `Case { case_id } \| Scope { scope: NonEmptyString } \| All`; `ValidatedSeatBinding::new(role, binding, spec)` allows `All` only when `spec.roles[role].view == ViewPolicy::All` | Malformed seat binding combinations or non-`All` role bound with `binding: "all"` |
| `ActiveSeat<'a>` & `EligibleSeat<'a>` | `telar-core::seat` / `telar-core::case` | `ActiveSeat` borrowed only when `seat.phase == SeatPhase::Active`; `EligibleSeat` constructed solely by the one `seat_eligible_for_case(active_seat, case)` predicate | Answer or message admitted for a closed, wrong-case, or wrong-scope seat, or drift between `seat_debts` and `submit_answer` |
| `AuthorizationProof` | `telar-core::case` (crate-private) | Constructed solely by `authorize_seat(eligible_seat, class, &role_availability, spec)`; carries `class`, `by_seat`, `by_role`, `on_behalf_of` | Emitting `Fact::AuthorizationRecorded` or satisfying `NeedSpec::Authorization` from payload data instead of seat authority |
| `AdmittedCaseData(DataMap)` & `OpenOrigin` | `telar-core::case` / `telar-core::trail` | Constructed solely by `admit_external_open_data` (no `engineManagedFields` keys from caller, defaults filled) or `admit_child_open_data` (only `allowFromParentEffect: true` engine fields from checked parent effect) | Standalone `open` seeding `decisions`, `governingDecisions`, `pendingOperation`, or `pendingDecisionClass` |
| `MessageOrigin` & `PendingStepEffects` | `telar-core::trail` / `telar-core::case` | `MessageOrigin::DirectSeat { from_seat } \| StepEffect { step }` separates seat messages from engine effects; `PendingStepEffects` queues full recomputed `CaseDataRecorded`/`CaseOpened`/`MessageRecorded` facts (including exact `origin.step` and `derive_step_effect_from_role`) on `StepTaken` and must drain before batch close | Replay accepting altered `CaseDataRecorded` values, false message provenance (`origin.step` or `from_role`), spoofed `StepEffect` payloads, or dropped declared effects |
| `AdmittedRoleAnswerShape` | `telar-core::protocol` | Built once per `(protocol, state, role)` at `StoredInstallationSpec::admit()` with one `SchemaName` and disjoint variant-to-step map | Competing debt shapes for one `(case, role)` or divergence between `debts` enumeration and `submit_answer` dispatch |
| `BoundResolution` | `telar-core::trail` | Closed enum `Hold { rationale: NonEmptyString } \| Abort { reason: NonEmptyString }` decoded with `#[serde(deny_unknown_fields)]` solely for built-in `bound-resolution` debts; persisted on `Fact::BoundResolved` as `resolution: BoundResolutionKind` + `note: NonEmptyString` | Stringly-typed resolution names, missing rationale/reason, or globally reserving `Hold`/`Abort` for installation schemas |
| `ParsedTemplate` | `telar-core::protocol` | `Vec<TemplatePart>` (`Literal(String) \| Placeholder(FieldName)`) compiled once at spec admission after verifying every placeholder exists in `MessageDecl.payload` | Runtime template parsing errors, logic tags, or undeclared placeholders |
| `ChildEndOutcome` | `telar-core::trail` | Closed enum `Closed \| Cancelled` | Non-terminal child status recorded in `Fact::ChildEnded` |
| `Brief` | `telar-std::brief` | Private fields using `telar_core::protocol::NonEmptyString`, constructible only by `Brief::new` / `Brief::from_value` enforcing non-empty `options`, unique `options[*].id`, and `recommendation.option_id` present in `options` | Invalid `Brief` constructed or accepted by `BriefValidator` |

## 9. Size Plan

Estimated total: **~5,350 changed lines** across **7 dependency-ordered PRs**, each at most 1,000 changed lines and independently compiling and green on `just check`:

| PR | Scope | Est. changed lines | Independent proof (`just check`) |
|---|---|---:|---|
| **1** | Published schema + wire-admission landing: `telar.spec.v1.schema.json` (OQ1 `children` `oneOf` split, `TypeSchema::Number` `exclusiveMin`/`exclusiveMax`, optional `protocol.bounds` + `step.bound.ref`) + `telar.scenario.v1.schema.json` (OQ2 built-in `bound-resolution` shape + closed `reason` enum `["bound-reached"]`) + `docs/design/examples/bound-resolution-parity.json`; `telar-core::protocol` `NonEmptyString`, `exclusiveMin`/`exclusiveMax` (`RawTypeSchema`/`TypeSchema`/`check_num_val`), `RawProtocol.bounds` + `RawStepBound` (inline vs `{ ref }`) + `BoundKey` wire decoding & admission (`step.bound.ref` resolved in `protocol.bounds`), and OQ1 `children` decoding & admission; `telar-scenario` preflight reporting `protocol.bounds`/`step.bound.ref` as `UNSUPPORTED` until the reducer/engine lands | ~650 | `StoredInstallationSpec::admit()` positive + negative wire-admission tests for `protocol.bounds`/`step.bound.ref`, `exclusiveMin`/`exclusiveMax` (`check_num_val`), and OQ1 `children` `oneOf`, plus `telar-scenario` preflight `UNSUPPORTED` check for shared bounds green |
| **2** | `telar-core::protocol` remaining T5a semantic verification in `admit_verify.rs` (cycle-bounding check across inline + shared bounds, `bound-reached.step` resolving through a declared bounded step's `BoundKey`, `AdmittedRoleAnswerShape`, `ParsedTemplate`, `openData`/`engineManagedFields`, `FromCaseField`, `RecordData`/`OpenChild`/`EmitMessage`) and full-surface `telar.spec/1` admission conformance tests | ~650 | Full-surface spec admission + negative semantic tests (including rejecting bare `protocol.bounds` keys in `bound-reached.step`) green |
| **3** | `telar-std::brief` (`Urgency`, `StdTypedRef`, `BriefOption`, `BriefRecommendation`, `Brief`, `BriefValidator`, `register_validators`, depending only on PR 1's `NonEmptyString`) + `docs/design/examples/std-brief-parity.json` | ~450 | `telar-std` unit + `std-brief-parity.json` tests green; zero `telar-core -> telar-std` dependency |
| **4** | `telar-core::seat` (`SeatId`, `SeatBinding`, `ValidatedSeatBinding`, `SeatRecord`, `ActiveSeat`, `seat_eligible_for_case`, view computation) + `telar-core::trail` (`OpenOrigin`, `MessageOrigin`, `BoundResolution`, `ChildEndOutcome`, 10 T5a `Fact` variants, `Fact::case_id() -> Option<&CaseId>` returning `None` for non-case facts, `StoredEntry::check` nullable `case_id` trust boundary) + exhaustive `ReplayError::UnsupportedFact` arms in `telar-core::case::apply_entry_to_table` (zero wildcard arms) + `telar-store` round-trip | ~800 | Compiles cleanly under `clippy -D warnings`; `trybuild` A7 check + SQLite round-trip & tamper tests (including `case_id IS NULL` non-case facts) green |
| **5** | `telar-core::case` shared `WorldReducer` and causal-batch `replay_from_store` replacing PR 4's `UnsupportedFact` arms (`OpenOrigin`, `MessageOrigin` with full emitted-fact + `derive_step_effect_from_role` provenance matching, `BatchAnswer`/`BatchAuthorization`/`BatchMessage` matching, `PendingStepEffects` recomputation, shared + inline bounds, `BoundResolved` payload parity, per-visit check reducer, `no_open_children`, cascading cancel, `verify_batch_complete`) | ~950 | Split-conjunction check replay test + per-fact positive and negative causal tamper replay tests (altered `CaseDataRecorded`, mismatched `AuthorizationRecorded`, spoofed `MessageRecorded` payload and provenance-only `origin.step`/`from_role` mutations, dropped effect, mismatched `BoundResolved`) green |
| **6** | `telar-core::case` live `Engine` (`open_case` with `openData`/`engineManagedFields`/`parent`/`for_role`/`scope`, `bind_seat`/`close_seat`/`set_role_availability`, `submit_answer` 8-step refusal precedence, `AuthorizationProof`, shared-budget + `closing` `BoundResolution` with free unbounded exits, `record-data`/`open-child`/`emit-message`, `send_message`, `debts`/`seat_debts`/`seat_view`, cascading `cancel_case`) | ~900 | Refusal-precedence matrix, unified debt parity, seat-scope, mixed-variant shared-budget + non-abort completion at the limit, and `no_open_children` tests green |
| **7** | `telar-scenario` T5a loader (`bind-seat`/`close-seat`/`role-availability`/`answer`/`message`/`step.bind` with signed `i64` `binding.index` default `-1`/`world.seats` `scriptedSeatReply`/`expect.{debts, seatDebts, views}`), executor (including deterministic `world.seats` drain through `Engine::submit_answer`), matchers, preflight update (enabling `protocol.bounds`/`step.bound.ref`), and `telar-cli` `telar_std::register_validators` wiring for both `scenario run` and `scenario replay` | ~950 | Full T5a scenario suite (Stories 1–7 equivalents, `std-brief-parity.json`, `bound-resolution-parity.json`, mixed-variant bound exhaustion with non-abort completion, positive + negative `world.seats` scripted-seat tests with script-free replay) green with zero `--allow-unsupported` |

## 10. Decided Cross-Slice Contracts

- **OQ1 (Decided):** Split `NeedDecl::Children` in `telar.spec.v1.schema.json` into two `oneOf` branches (`condition: "ended"` forbidding `state`; `condition: "state"` requiring `state`), landed in T5a PR 1 so the published schema stays the single source of truth.
- **OQ2 (Decided):** Publish the built-in `bound-resolution` answer shape (`{ "_tag": "Hold", "rationale": "<non-empty>" }` | `{ "_tag": "Abort", "reason": "<non-empty>" }`) strictly for `shape: "bound-resolution"` (without reserving `Hold`/`Abort` globally) with a shared parity fixture, store `note: NonEmptyString` on `Fact::BoundResolved`, and tighten `expect.debts[*][*].reason` and `expect.seatDebts[*][*].reason` in `telar.scenario.v1.schema.json` to a closed enum (currently `["bound-reached"]`) rather than a literal so future debt reasons extend cleanly without a format change.
- **F7/F8 Schema Additions (Decided, T5a PR 1):** Add optional `exclusiveMin`/`exclusiveMax` on `TypeSchema::Number` (preserving strict `> 0` without changing T2 hashes) and optional `protocol.bounds` + `step.bound: { ref }` (so multiple conversation exchange steps share one budget without duplicating bound declarations).

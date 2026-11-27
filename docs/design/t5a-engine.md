# T5a Design: Engine Support for the Tracer Bullet (`telar`)

## 1. Goal and Binding Decisions

Extend `telar` above T2 with the exact core and `telar-std` capabilities needed to run all seven Milestone A tracer-bullet scenarios (Guild Stories 1–7) end-to-end in Rust via `telar scenario run` with mandatory restart replay and zero `--allow-unsupported` allowance.

T5a depends on T2 and blocks `telar-guild` T5 (build log L22). Every capability uses core/std vocabulary only (A1), keeps `telar-core` pure and synchronous (A2), preserves A3–A7 (including zero `telar-core -> telar-std` dependency, F15), and keeps QuickJS out of Milestone A (A6).

## 2. Capability Matrix Required by T5 Fixtures

| Category | Constructs Implemented in T5a |
|---|---|
| **Core inputs** | `open` (with `parent`, `forRole`, `scope`), trusted host controls (`bind-seat` [`case` \| `scope` \| `all`], `close-seat`, `role-availability`), `answer` (authenticated `seat`), `message` (authenticated `seat`), `clock`, `cancel` (cascading) |
| **Needs** | `check`, `any`, `answer { roles, shape, variants? }`, `authorization { class }` and `authorization { classFromCaseField, allowedClasses }`, `children { protocol?, condition: "ended" \| "state", state?, allowEmpty }`, `message { messageKind, fromRoles }`, `bound-reached { step }` |
| **Effects (`then`)** | `record-data { mode: "set" \| "append", targetField, fromAnswerField \| value \| valueMap }`, `open-child { protocol, forRole, seatScopeFromField?, dataMap }`, `emit-message { messageKind, toRole, payloadMap? }` |
| **Debts** | Single admitted `OpenDebt` per `(case_id, role)` backed by one declared answer union per state/role (F21); identical model for enumeration and answer payment |
| **Bounds** | Static per-scope `bound.byField` resolution from pinned `cases` artifact (F9); runtime round tracking; payable `BoundResolution` (`Hold` \| `Abort`) from every bounded state including `closing` with open children (F8) |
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

`bind-seat`, `close-seat`, and `role-availability` are trusted host / scenario-driver control operations (not unconstrained participant operations).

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

### Per-Scope Pinned Bounds, Payable Limit Resolution, Closure Guard, and Effects (F8, F9, F12, F17)

- **Effective bound resolution (F9)**: `CaseOpened` resolves each bounded step's limit from `bound.by_field` (`case.data[field]`) falling back to `bound.max`, strictly from the pinned `cases` artifact.
- **Bound exhaustion and payable resolution (F8)**: Exhausting a bound refuses with `BOUND_REACHED`, emits `Fact::BoundLimitReached`, and exposes `BoundResolution` (`Hold` | `Abort`) to `bound.on_limit` from every bounded state including `closing` with open children. `Hold` emits `Fact::BoundResolved { resolution: "hold" }`, clears the `BoundReached` debt, and keeps the exhausted edge permanently locked so `closing` waits cleanly for children to end; `Abort` emits `Fact::BoundResolved { resolution: "abort" }` and cascades cancel atomically.
- **Universal `no_open_children` closure invariant (F17)**: `Engine` refuses `CaseClosed` (live and replay) whenever ANY direct child of ANY protocol is `Open` or `FinalPendingEffects` (`OPEN_CHILDREN_REMAIN`). Omitting `protocol` on `NeedSpec::Children` checks all child protocols.
- **`record-data`**: supports `fromAnswerField`, `value: ArgValue` (`$field` | `$answer` | `$literal`), or `valueMap: Record<string, ArgValue>` (building structured case/decision objects from admitted fields/answers/literals without expression syntax).
- **`open-child` (F12)**: always opens at the child protocol's declared `start` state (auto-running only zero-need automatic steps) using strictly legal `argValue` bindings in `dataMap`.
- **Cascading cancel**: `cancel(case_id, reason)` cancels all non-ended descendants post-order and `case_id` in one atomic `batch_id`.

## 4. T5a Replay Fact Inventory and Per-Visit + Causal Batch Evidence (F18)

All T5a facts extend `telar_core::trail::Fact`, carry `batch_id` and pinned `spec_version` (F4), and pass `StoredEntry::check` (A7). Replay reuses **T2's exact per-visit evidence reducer** for inherited check needs and ties answer/authorization/message evidence to the causal transition batch:

| Fact Kind | Key Fields | Replay Evidence Check (F18) |
|---|---|---|
| `case-opened` | `case_id, protocol, parent?, for_role?, scope?, origin, data` | Pins `spec_version`; checks `protocol` & `data_schema`; if `origin == External`, verifies every `engine_managed_fields` entry equals its declared `default` (or is absent) (`ReplayError::ForbiddenInitialField`); if `origin == ChildEffect { parent_case_id, parent_step }`, verifies the same causal `batch_id` contains a justified `StepTaken` for `(parent_case_id, parent_step)` whose declared `open-child` effect evaluates to the exact recorded `data` (`ReplayError::UnjustifiedChildOpen`) |
| `seat-bound` | `seat_id, role, binding` | Checks `role` exists; `All` allowed only if default view is `All` |
| `seat-closed` | `seat_id` | Checks seat was `Active` |
| `role-availability-changed` | `role, available, reason?` | Updates replayed availability map |
| `answer-recorded` | `case_id, seat_id, role, shape, payload` | Checks `seat_eligible_for_case`, `role == seat.role`, and `payload` schema + validator |
| `authorization-recorded` | `case_id, class, by_seat, by_role, on_behalf_of?` | Verifies class policy against `by_role` and replayed `role_availability` |
| `message-recorded` | `case_id, from_seat, from_role, to_role, message_kind, payload, rendered` | Checks message schema, validator, and logic-less template output |
| `case-data-recorded` | `case_id, field, mode, value` | Applies `set`/`append` and re-validates `data_schema` |
| `bound-limit-reached` | `case_id, step, limit, owner_role` | Checks step counter `== limit` |
| `bound-resolved` | `case_id, step, resolution, rationale` | Checks `step` was bound-locked and authenticates caller via the causal batch's `AnswerRecorded` (`role == owner_role`, BN4) |
| `check-observed` | `case_id, check, args, ok, hint?` | Updates the case's **per-visit latest matching check observation** (exact T2 reducer; survives across batches within the same `visit`!) |
| `step-taken` | `case_id, step, from, to, visit` | Checks pinned version (F4), legal edge, AND every need: `Check`/`Any` checked against the **per-visit check reducer** (latest matching observation of the current `visit`, NO same-batch restriction!); `Answer`/`Authorization`/`Message` checked against the **causal transition batch**; `Children` checked against current replayed child phases. Missing evidence fails with `ReplayError::UnjustifiedTransition`. |
| `case-closed` | `case_id, state` | Checks `state ∈ final` AND zero open children of any protocol (F17) |
| `case-cancelled` | `case_id, reason` | Checks not terminal |
| `child-ended` | `parent_case_id, child_case_id, protocol, outcome` | Checks child is `Closed` or `Cancelled` |

## 5. Test Seam (T5a Proofs)

1. **Authorization, open-data guard, & refusal precedence matrix (F2)**:
   - Standalone `open` on `conversation` supplying `decisions` (forged `ApproveSpend` approval) or `pendingOperation`/`pendingDecisionClass` -> refused (`FORBIDDEN_INITIAL_FIELD`), zero facts emitted.
   - Standalone `open` on `outcome` supplying `governingDecisions` -> refused (`FORBIDDEN_INITIAL_FIELD`), zero facts emitted.
   - Replay tamper tests: persisted `CaseOpened { origin: External }` containing a seeded decision fails with `ReplayError::ForbiddenInitialField`; persisted `CaseOpened { origin: ChildEffect }` without a matching causal parent `StepTaken` fails with `ReplayError::UnjustifiedChildOpen`.
   - Wrong-role (`WRONG_ROLE`), reserved operation routed via delegated choice (`INVALID_ANSWER_SHAPE`), delegated `ResolveDecision` on a `money`-derived pending debt while away (`UNAUTHORIZED_CLASS`), direct `DecideSpend` while away (`UNAUTHORIZED_CLASS`), delegated `ResolveDecision` on a `decide-as-user`-derived debt while away (succeeds), and authenticated `user` resolving `money` (succeeds).
2. **Unified debt enumeration and discharge proof (F21)**: in `waiting-on-you`, assert `debts["$c"]["user"]` is ONE exact debt `{ shape: "waiting-on-you-answer", variants: ["ResolveDecision", "UserReply"] }`; prove paying `UserReply` discharges the debt cleanly on conversation A and paying `ResolveDecision` discharges the debt cleanly on conversation B.
3. **Unified seat scope enforcement (F16)**: wrong-scope and wrong-case lead seats see zero debts for `$o_beta` AND receive `SEAT_NOT_ELIGIBLE` when submitting answers; `$lead_beta` sees the debt and pays cleanly.
4. **Bound limit in `closing` with open child + per-scope `byField` bounds (F8, F9)**: `alpha = 2` exhausts `reopen-close` in `closing` with open child -> `chief-of-staff` pays `BoundResolution::Hold` -> child closes -> parent closes; `beta = 50` passes exchange 3.
5. **Universal no-open-child closure guard + cascading cancel (F8, F17)**: parent `outcome` refuses `OutcomeResult` (`OPEN_CHILDREN_REMAIN`) while child escalation `conversation` is open; closes once child ends.
6. **Per-visit check reducer + causal-batch replay tests (F18)**:
   - **Positive split-conjunction test**: T2-style step requiring BOTH `release.ci-green` AND `release.health-ok`, observed across two separate inputs/batches on the same `visit` -> advances and passes mandatory restart replay under the T5a binary!
   - **Negative missing-authorization corruption test**: deleting `AuthorizationRecorded` from a persisted reserved-decision batch fails replay with `ReplayError::UnjustifiedTransition`.
7. **Std `Brief` validator seam (F15)**: runner registers `telar_std::register_validators`; invalid `recommendation.optionId` fails; `StdTypedRef { kind: "pr", ... }` succeeds; unregistered validator ID returns `UNSUPPORTED`.
8. **Guild Stories 1–7 green end-to-end**: all seven compiled `telar-guild` T5 scenarios pass `telar scenario run` with exit `0`, mandatory restart replay, and zero `--allow-unsupported`.

## 6. Builder Notes

- **BN4:** Test that the bound-resolution answer's recorded seat and role are available on replay. `BoundResolved` carries no separate caller field; replay reuses the authenticated `AnswerRecorded` fact in the same causal `batch_id` rather than duplicating authority fields.
- **T2 `bind-seat` compatibility note:** `t2-minimal-engine.md` remains pinned at `032f883` for the T2 builder. The `bind-seat` discriminated `binding: "case" | "scope" | "all"` shape lands with T5a; note the shape change in unsupported-input diagnostics (it affects only constructs T2 reports `UNSUPPORTED`, never executable T2 fixtures).
- `telar-std` ships a shared `examples/std-brief-parity.json` fixture (valid Brief with `"pr"` ref + invalid `recommendation.optionId` Brief) consumed by both Rust and TS tests.

# T8a Design: Child Filters and Projected Fields (`telar`)

## Ticket

**T8a: A parent waits on the right children, and a case's static settings come from the spec.**

guild's full outcome (telar-guild T8) needs three things the engine lacks. A merge must count only the readings of the current head, not those of an earlier round. A parent must branch on how a child ended, for example a size judgment that ended in `split`. And a case needs settings that depend on its project, such as whether the project is production-ready, fixed in the spec the way `bound.byField` fixes a bound. A fourth fix is small: a step whose need is `bound-reached` should appear in a debt only when the bound is reached.

Blocks telar-guild T8 and the last PR of telar-guild T6. Depends on nothing beyond `main`.

Acceptance criteria:

- [ ] A `children` need with `where` counts only children whose field equals the parent's field.
- [ ] A `children` need with `condition: "ended-in"` holds only for children that ended in the named final state.
- [ ] An engine-managed field with `byField` takes its value from the spec at open, and a change to the projected values changes `casesHash`.
- [ ] A step needing `bound-reached` is not offered in a debt before its bound is reached.
- [ ] Every existing vector in `examples/t2-spec-vectors.json` keeps its hash.

## 1. Goal and Binding Decisions

- The spec stays data with no expression language ([ADR 0010](../adr/0010-the-spec-is-data-with-no-expression-language.md)). `where` is field equality only, the same kind of static lookup as `bound.byField`.
- A case closes only when its children have ended ([ADR 0027](../adr/0027-a-case-closes-only-when-its-children-have-ended.md)). `ended-in` reads children that already ended. It does not change that rule.
- Caller data and engine-managed fields stay apart ([ADR 0025](../adr/0025-a-case-opens-with-caller-data-and-engine-managed-fields-apart.md)). A `byField` field is engine-managed: no caller and no parent effect may set it.

## 2. Data Shapes

Spec additions (`telar.spec.v1.schema.json`), all optional, so specs that do not use them keep their hash:

```jsonc
// needDecl, kind "children": one more condition and an optional filter
{ "kind": "children", "protocol": "reading",
  "condition": "ended-in", "state": "ready",          // new condition; "state" required with it
  "where": { "childField": "head", "parentField": "head" },  // new, optional
  "allowEmpty": false }

// protocol.engineManagedFields[f]: a value projected from the spec at open
{ "seenBy": { "byField": { "field": "project",
                           "values": { "alpha": "check", "beta": "judgment" } },
              "default": "none",
              "allowFromParentEffect": false } }
```

Core types (`telar-core::protocol`):

```rust
pub enum ChildrenCondition {
    Ended,
    State(StateName),
    EndedIn(FinalStateName), // admitted only if the child protocol lists it in `final`
}

pub struct ChildFilter { child_field: FieldName, parent_field: FieldName } // both admitted fields

pub enum ManagedFieldSource {
    Default(ExactJson),
    ByField { field: FieldName, values: BTreeMap<String, ExactJson>, default: ExactJson },
}
```

`FinalStateName` is a `StateName` that admission found in the child protocol's `final` list, so `EndedIn` cannot name a state a child can never end in. `ManagedFieldSource::ByField` always carries a `default`, so every case gets a value.

## 3. Module Map

| Module | Change |
|---|---|
| `telar-core::protocol` (`spec.rs`, `admit_verify.rs`) | Decode `ended-in`, `where`, `byField` on managed fields; admission checks below |
| `telar-core::case` (`steps.rs`) | `children_need_met` applies `ChildFilter` and `EndedIn`; `step_reachable_for_debt` evaluates `bound-reached` |
| `telar-core::case` (`open` path) | `admit_external_open_data` and `admit_child_open_data` fill `ByField` values |
| `telar-core::trail` | No new fact. `CaseOpened.data` already holds the filled value, and replay recomputes it |

## 4. Boundaries

| Boundary | Single source of truth | Single decode path | Conformance test |
|---|---|---|---|
| Spec JSON | `telar.spec.v1.schema.json` | `parse_strict_json` → schema → `Raw*` → `admit_verify` (the existing path) | Admission tests: `ended-in` with a non-final state refused; `where` naming an undeclared field refused; `byField.field` not a string field refused; `byField` value failing the field's `TypeSchema` refused |
| Case open | Pinned `cases` artifact | The existing `admit_*_open_data` functions, which now also fill `ByField` | Live and replay: a forged `CaseOpened` whose `byField` value differs from the spec fails replay with `ReplayError::ForbiddenInitialField` |

## 5. Invariants as Types

| Type | Invariant | Failure it rules out |
|---|---|---|
| `ChildrenCondition::EndedIn(FinalStateName)` | The state is final in the child protocol, checked once at admission | A parent waiting forever on a state no child ends in |
| `ChildFilter` | Both fields exist in their protocols' `data` schemas | A filter that silently matches nothing |
| `ManagedFieldSource::ByField` | Has a `default`, and every value passes the field's `TypeSchema` | A case with no value, or a value the data schema refuses on replay |

## 6. Cross-Repo Contracts

| Contract | Owner | Consumer |
|---|---|---|
| `children.where`, `condition: "ended-in"`, `engineManagedFields[f].byField` in `telar.spec.v1.schema.json` | telar (this ticket) | telar-guild `lowerEffectSchema` and protocol builder (T8 PR 1) |

## 7. Size Plan

One PR, about 600 changed lines (300 code, 300 tests). It builds and proves alone on `main`.

| PR | Scope | Est. lines | Proof |
|---|---|---:|---|
| 1 | Schema additions, decoding, admission checks, `children_need_met`, `byField` fill on both open paths, debt reachability for `bound-reached`, tests | ~600 | `just check`; admission negatives; a scenario in `crates/telar-scenario/tests` with two reading rounds where only the second round's readings count; replay tamper test on a `byField` value; the T2 vectors unchanged |

## 8. First Failing Tests

1. `children_where_counts_only_matching_head`: a parent with two `reading` children on head `a` (ended `reopen`) and two on head `b` (ended `ready`), parent `head = b`. The need `{condition: "ended-in", state: "ready", where: head}` holds. With `parent.head = a` it does not.
2. `ended_in_refuses_non_final_state_at_admission`.
3. `by_field_fills_engine_managed_value_and_changes_cases_hash`.
4. `bound_reached_step_absent_from_debt_until_limit`.

## 9. Out of Scope

- Comparisons other than equality, and counting children. guild opens a round's readings in one step, so "all matching children" is enough.
- Reading a child's data from the parent. A parent branches on how a child ended, never on its fields.

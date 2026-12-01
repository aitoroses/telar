# ADR 0049: A seat binding is a key the role chooses

## Status

Accepted. 2026-11-30, the User's decision W68. Extends [ADR 0022](0022-authority-comes-from-the-seat-never-from-the-payload.md) and keeps [ADR 0033](0033-a-blind-view-admits-only-a-seat-bound-to-that-case.md).

Built: keys and eligibility (#225), `roster.bindings` and its admission, and binding by the roster. Next: `scope` removed from cases and `OPEN_NEEDS_ANCESTOR` (PR 3), adopt re-admission (PR 4).

## Context

A seat was bound to one case, to every case, or to a `scope`. A `scope` is one string per case, set when the case opens or copied from a data field into a child. One string cannot serve two partitions. For example, a lead per project and an architect per area both need the same outcome case, but with different keys.

## Decision

1. **The role chooses its key, as data.** A role declares in the roster part ([ADR 0009](0009-a-version-has-a-cases-part-and-a-roster-part.md)) which cases share one seat. It does so with no expression language ([ADR 0010](0010-the-spec-is-data-with-no-expression-language.md)):

   | Binding | One seat per |
   |---|---|
   | `{by: "case"}` | case |
   | `{by: "all"}` | installation |
   | `{by: "field", field}` | value of a required string field of the case data |
   | `{by: "ancestor", protocol}` | nearest case of that protocol on the path from the case to the root, the case itself included |

2. **A seat records its resolved key.** `seat-bound.binding` is one of these:
   - `{kind: "case", case_id}`;
   - `{kind: "all"}`;
   - `{kind: "field", field, value}`;
   - `{kind: "ancestor", protocol, case_id}`.

   Replay reads the key from the fact and needs no lookup. A trail written before this decision may hold `{kind: "scope", scope}`, which is read as `{kind: "field", field: "scope", value: scope}`. On such a trail, a case's opening `scope` answers for its `scope` field.
3. **Eligibility stays one predicate** ([ADR 0022](0022-authority-comes-from-the-seat-never-from-the-payload.md)):
   - a `field` key admits a case whose data holds that value;
   - an `ancestor` key admits a case whose nearest case of that protocol, itself included, is the key's case;
   - on a case blind for the role, only a `case` key admits ([ADR 0033](0033-a-blind-view-admits-only-a-seat-bound-to-that-case.md)).
4. **`scope` is not a primitive.** A case carries no scope. A key field is ordinary case data, which an opening or a child's data map sets.
5. **Admission and versions.** `telar check` checks each binding against every version that still has open cases, and so does adopt. Each refusal has a code, a path and a fix.
   - A `field` must be a required string field of every protocol where the role owes, and nothing may write it after open.
   - An `ancestor` protocol must sit on every path of the `children` graph to each such protocol, and none of those protocols may open as a root.
   - A changed field is refused today. The fixes are to keep the binding, or to wait for the open cases on the older version to close. Migrations ([ADR 0008](0008-a-version-is-a-content-hash-and-open-cases-end-on-theirs.md)) are decided but not built. When they exist, they are the third fix.
   - When a role's binding changes, adopt closes that role's seats, and the host binds new seats by the new key.

## Consequences

- One role can serve one partition per seat. A team changes the partition by changing the role's binding, not by changing its cases.
- The `telar.trail/1` version is unchanged. New readers read every older trail.
- An installation that relied on a child inheriting `scope` copies the key field into the child's data.

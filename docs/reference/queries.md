# Queries

[Queries](../learn/05-versions-and-queries.md#query) read an [installation](../learn/01-why-telar.md#installation)'s [trail](../learn/01-why-telar.md#trail) (`telar.trail/1`) without mutating it ([ADR 0038](../adr/0038-telar-runs-the-queries-an-installation-declares.md), [ADR 0043](../adr/0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)). For a walkthrough, see [Declare and test a query](../guides/declare-a-query.md). Run any query from the team's configuration directory:

```sh
telar query [--all] [--json] <name> [<arg>...]
```

Every single-instance query prints `{"query":"<name>","rows":[...]}` on stdout (target another registered instance with `-i <instance>` before `query`). With `--all`, `telar query` runs `<name>` read-only across every registered instance, attaching `"instance": "<name>"` to each row and isolating per-instance skips or load faults (`NO_TRAIL`, `UNKNOWN_QUERY`, `INVALID_REGISTRATION`, `TRAIL_ERROR`, `CONFIG_NOT_FOUND`, `CONFIG_ERROR`, `QUERY_FAILED`) into `skipped` without aborting healthy instances; it prints an aligned table on a TTY and `{"query":"<name>","rows":[...],"skipped":[...]}` when piped or given `--json`. Without `TELAR_SEAT`, a query reads the whole trail as the host. With `TELAR_SEAT` set, a single-instance query reads only that seat's view ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md) D2, D4); see [Multi-instance supervision](host.md#multi-instance-supervision-pause-and-resume) for cross-instance `TELAR_SEAT` rules:

- The SQL runs on an in-memory copy of the trail; the home trail is not attached. The copy holds every `spec_artifacts` row and the facts of the cases in the seat's view, except a `child-ended` fact whose child is out of view and the message facts of messages not delivered or withheld to this seat (the messages `telar show` gives it). It also holds the case-less `seat-bound` and `seat-closed` facts of the seat and of the seats eligible for a case in its view.
- The read-model tables hold only the cases in the view, and `facts` only their facts, so the std `cases` and `case-story` queries do too. A case out of view reads the same as a case that does not exist.
- The installation module is loaded from the configuration directory the home records, so a seat can run a query from its own directory.

## Std queries

`telar/std` exports queries that an installation lists in `defineInstallation({ queries })`, like any query it declares. Telar runs only the queries an installation lists, and std queries get nothing a declared query does not. `telar/std` also exports their row schemas, `CasesRow`, `CaseStoryRow` and `CaseSpendRow`, as Standard Schema v1 validators.

```ts
import { defineInstallation, type Installation } from "telar/spec";
import { caseSpend, caseStory, cases, judgmentAccuracy } from "telar/std";
declare const spec: () => Installation;

export const acme = defineInstallation({ name: "acme", queries: [cases, caseStory, caseSpend, judgmentAccuracy], spec });
```

### `cases`
```ts
import { cases, type CasesRow } from "telar/std"; import type { Query } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof cases, Query<CasesRow>> = true;
```
`telar query cases` lists every [case](../learn/01-why-telar.md#case) on the [trail](../learn/01-why-telar.md#trail) in case-id order. It reads the `cases`, `debts` and `clock` tables of [the read model](#the-read-model). See [Query](../learn/05-versions-and-queries.md#query).

| Field | Type | Meaning |
| --- | --- | --- |
| `case` | `string` | Case identifier (`c-000001`) |
| `protocol` | `string` | Protocol name |
| `state` | `string` | Current state name |
| `phase` | `string` | `open`, `final-pending-effects`, `closed`, or `cancelled` |
| `parent` | `string \| null` | Parent case identifier, or `null` for a root case |
| `enteredAt` | `integer` | Unix milliseconds when the case entered `state` |
| `timeInStateMs` | `integer` | Milliseconds in `state` (until now if open, or until close/cancel if ended) |
| `waitingOn` | `string[]` | Sorted distinct roles the case currently waits on |

### case-story <case>

`telar query case-story <case>` lists every fact recorded for one case (`facts.case_id = :case`) in append order, or an empty `rows` array when the case has no facts. It reads only `facts`, so it does not replay the trail. An argument that is not a case identifier (`c-` and at least six digits) is refused with `INVALID_QUERY_ARGS`.

| Field | Type | Meaning |
| --- | --- | --- |
| `seq` | `integer` | Trail append sequence number |
| `id` | `string` | Fact identifier (`f-000001`) |
| `when` | `integer` | Fact timestamp in Unix milliseconds |
| `kind` | `string` | Fact kind from [Trail](trail.md) |
| `who` | `string` | Role and seat (when known) or provenance source |
| `what` | `string` | Summary of what the fact recorded |
| `why` | `string` | Trigger, step, origin, reason, or provenance method |

### case-spend <case>

`telar query case-spend <case>` gives the spend on one case and its descendants by share, role and seat. It reads only `work-recorded`, `answer-recorded`, `case-opened` and `seat-bound` facts, so it does not replay the trail. Descendants are the cases whose `case-opened` `parent` leads back to `<case>`. An argument that is not a case identifier is refused with `INVALID_QUERY_ARGS`.

A turn is one `work-recorded` fact, and its USD is `evidence.readings.usd`, then the `readings.usd` of facts recorded before `evidence`, or 0 when both are absent. A turn counts for every case its own seat answered between its `started_at` and 60 seconds after its `ended_at`, split evenly across those cases, including cases outside the lineage. Every seat with an `answer-recorded` fact on a lineage case, at any time, gets an `unattributed` row for its turns that answered nothing in their window. Nothing else is guessed. A seat that never answered any case belongs to no case, so no `case-spend` reports it. So `case` rows summed over every case, plus one `unattributed` row per seat that answered, plus the `work-recorded` USD of seats with no `answer-recorded` fact, equal the trail's total `work-recorded` USD.

Under `TELAR_SEAT` the query returns no rows, because `work-recorded` facts carry no case and a seat's view holds only its cases' facts ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md)). Run it as host.

| Field | Type | Meaning |
| --- | --- | --- |
| `share` | `string` | `case` for answers on `<case>`, `descendants` for answers on its descendants, `unattributed` for the seat's turns that answered nothing |
| `role` | `string` | The role the seat was first bound to |
| `seat` | `string` | Seat identifier (`s-000001`) |
| `turns` | `integer` | Distinct turns counted in the row, at least 1 |
| `usd` | `number` | Sum of the row's USD, not rounded |

Rows are ordered `case`, `descendants`, `unattributed`, then by role and seat.

### judgment-accuracy

[`judgmentAccuracy`](std.md#judgmentaccuracy) (`name: "judgment-accuracy"`) queries judgment accuracy as [`JudgmentAccuracyRow`](std-types.md#judgmentaccuracyrow) rows.

## Declaring installation queries

Declare custom queries with `defineQuery({ name, args, sql, row })` from `telar/spec` and list them in `defineInstallation({ queries })`:

- `name`: matches `^[a-z][a-z0-9-]*$` and is unique within the installation.
- `args` (optional): one entry per argument, in the order the CLI takes them. Each name matches `^[a-z][a-zA-Z0-9]*$`. Each entry is `{ schema, description? }`: `schema` is a Standard Schema v1 that decodes the string a caller gives into a string, a finite number or `null`, and `description` is shown when a call is refused.
- `sql`: single read-only `SELECT` statement over [Trail](trail.md) (`PRAGMA query_only = ON`). It names each argument as `:<name>`. Telar refuses the query (`INVALID_QUERY`) when the SQL names a parameter that is not a declared argument, or a declared argument that the SQL never names.
- `row`: Standard Schema v1 decoding each row synchronously (pass an Effect schema through `Schema.toStandardSchemaV1`).

```ts
import { defineInstallation, defineQuery, type Installation, type QueryRowSchema, type StandardSchema } from "telar/spec";
declare const nonEmpty: StandardSchema<string>;
declare const countRow: QueryRowSchema<{ readonly n: number }>;
declare const spec: () => Installation;

const factsOf = defineQuery({
  name: "facts-of",
  args: {
    kind: {
      schema: nonEmpty,
      description: "a fact kind, such as case-opened",
    },
  },
  sql: "SELECT COUNT(*) AS n FROM facts WHERE kind = :kind",
  row: countRow,
});

export const demo = defineInstallation({ name: "demo", spec, queries: [factsOf] });
```

`telar query facts-of case-opened` runs it. A wrong call is refused with the query's call shape in `fix`, `telar query facts-of <kind> (<kind>: a fact kind, such as case-opened)`, and `telar query <unknown>` lists every declared query that way.

In TypeScript, `bindQuery(query, { kind: "case-opened" })` decodes the arguments the same way and returns the SQL and its named parameters, or the issues, each with the argument's path.

## The contract

`checkQuery(query, fixture)` from `telar/contract` returns the violations of the query contract, empty when it holds. std runs it on `cases`, `caseStory`, `caseSpend` and `judgmentAccuracy`. Run it in your installation's tests against each query you declare. `select` runs one statement on a trail you build, so the suite needs no runtime of its own. Back it with `node:sqlite`, which refuses a named parameter the SQL does not name.

```ts
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { checkQuery } from "telar/contract";
import { defineQuery, type QueryRowSchema, type StandardSchema } from "telar/spec";

const nonEmpty: StandardSchema<string> = {
  "~standard": { version: 1, vendor: "demo", validate: (v) => (typeof v === "string" && v.length > 0 ? { value: v } : { issues: [{ message: "non-empty" }] }) },
};
const countRow: QueryRowSchema<{ readonly n: number }> = {
  "~standard": { version: 1, vendor: "demo", validate: (v) => { const n: unknown = typeof v === "object" && v !== null ? Reflect.get(v, "n") : undefined; return typeof n === "number" ? { value: { n } } : { issues: [{ path: ["n"], message: "number" }] }; } },
};
const factsOf = defineQuery({
  name: "facts-of",
  args: { kind: { schema: nonEmpty, description: "a fact kind, such as case-opened" } },
  sql: "SELECT COUNT(*) AS n FROM facts WHERE kind = :kind",
  row: countRow,
});

const db = new DatabaseSync(":memory:");
db.exec("CREATE TABLE facts (kind TEXT); INSERT INTO facts VALUES ('case-opened');");
assert.deepEqual(checkQuery(factsOf, {
  select: (sql, params) => db.prepare(sql).all(params),
  args: { kind: "case-opened" },
  rows: [{ n: 1 }],
  invalidArgs: [{ args: { kind: "" }, path: ["kind"] }],
}), []);
```

| Rule | Holds when |
|---|---|
| `name` | the name matches `^[a-z][a-z0-9-]*$` |
| `args` | the fixture's args bind; each `invalidArgs` entry, a missing argument and an extra one are refused at their path |
| `params` | the SQL names exactly the declared arguments as `:<name>` |
| `rows` | the rows decode with `row` and equal `fixture.rows`, which is not empty |
| `pure` | two runs with the same args return the same rows |

## The read model

A query reads the engine's read model as three read-only tables beside the trail's `facts` and `spec_artifacts`. They are not stored facts: telar fills them from a replay of the trail when the query's SQL names one of them, so a query that does not name them pays nothing for them. telar fills them through the reader's `ReadScope`: every case for the host, and only the cases in the seat's view under `TELAR_SEAT`, so a case out of view stays absent ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md) D2). `cases` and `debts` mirror the `case` and `debt` shapes of `telar.show/1` ([schema](../design/telar.show.v1.schema.json)).

| Table | Column | Meaning |
| --- | --- | --- |
| `cases` | `id` | Case identifier (`c-000001`) |
| | `protocol` | Protocol name |
| | `parent` | Parent case identifier, or `NULL` for a root case |
| | `state` | Current state name |
| | `phase` | `open`, `final-pending-effects`, `closed`, or `cancelled` |
| | `data` | The case's data as JSON text. Read a field with `json_extract(data, '$.<field>')` |
| `debts` | `case_id` | The case that owes the debt |
| | `role` | The role that owes it |
| | `shape` | The answer shape that pays it |
| | `variants` | JSON array of the allowed variants, or `NULL` |
| | `waiting` | `1` when the case cannot advance until a seat acts, else `0` |
| | `seat_label` | JSON `{key, values}` a paying seat must hold, or `NULL` |
| | `message` | The message an ack debt answers, or `NULL` |
| | `bound_reached` | The step whose bound was reached, or `NULL` |
| `clock` | `now_ms` | One row. `telar query`: the wall clock, at least one millisecond after the last fact. `telar test`: the time of the scenario's last fact |

```sql
SELECT c.id, json_group_array(d.role) AS waitingOn
FROM cases c JOIN debts d ON d.case_id = c.id AND d.waiting
GROUP BY c.id
```

## Refusal codes

| Code | When |
| --- | --- |
| `NO_TRAIL` | `trail.sqlite` does not exist yet |
| `UNKNOWN_QUERY` | The installation does not list the query. `fix` lists the queries it lists, with their arguments |
| `INVALID_QUERY_ARGS` | Wrong number of arguments, or an argument its schema refuses. `fix` gives the query's call shape |
| `INVALID_QUERY` | The SQL's `:<name>` parameters differ from the declared arguments |
| `QUERY_FAILED` | SQL error, write attempt, replay error, or row decode error |

## API entries

### `QueryError`
```ts
import { QueryError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof QueryError>, [code: string, message: string]>, Eq<Flat<QueryError>, Flat<Omit<Error, "name"> & { readonly name: string; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "QueryError"`) thrown by [`defineQuery`](#definequery) (`INVALID_QUERY`) or [`decodeQueryRows`](#decodequeryrows) (`ROW_DECODE_ERROR`). See [Query](../learn/05-versions-and-queries.md#query).

### `bindQuery`
```ts
import { bindQuery, type Query, type QueryArgInput, type QueryArgs, type QueryBinding } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof bindQuery, <A extends QueryArgs>(query: Query<unknown, A>, input: QueryArgInput<A>) => QueryBinding> = true;
```
Validates string caller arguments against `query.args` schemas synchronously and returns `{ ok: true, sql, params }` or `{ ok: false, issues }`. See [Query](../learn/05-versions-and-queries.md#query).

### `decodeQueryRows`
```ts
import { decodeQueryRows, type Query } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof decodeQueryRows, <Row>(query: Query<Row>, rows: unknown) => readonly Row[]> = true;
```
Decodes a raw SQLite row array through `query.row` synchronously, throwing [`QueryError`](#queryerror) (`ROW_DECODE_ERROR`) on invalid or async rows. See [Query](../learn/05-versions-and-queries.md#query).

### `defineQuery`
```ts
import { defineQuery, type NoQueryArgs, type Query, type QueryArgs, type QueryRowSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defineQuery, { <Row>(query: { readonly name: string; readonly sql: string; readonly row: QueryRowSchema<Row> }): Query<Row, NoQueryArgs>; <Row, A extends QueryArgs>(query: { readonly name: string; readonly sql: string; readonly row: QueryRowSchema<Row> } & { readonly args: A }): Query<Row, A> }> = true;
```
Declares a frozen read-only [`Query`](#query) over the trail; throws [`QueryError`](#queryerror) (`INVALID_QUERY`) on an invalid name, invalid argument name, or empty SQL. See [Query](../learn/05-versions-and-queries.md#query).

### `NoQueryArgs`
```ts
import type { NoQueryArgs } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NoQueryArgs, Readonly<Record<string, never>>> = true;
```
Empty argument map type for a [`Query`](#query) that takes no positional CLI arguments. See [Query](../learn/05-versions-and-queries.md#query).

### `Query`
```ts
import type { Query, QueryArg, QueryRowSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Query<number, { readonly k: QueryArg<string> }>, { readonly name: string; readonly args: { readonly k: QueryArg<string> }; readonly sql: string; readonly row: QueryRowSchema<number> }> = true;
```
Declared query shape holding `name`, `args`, read-only `SELECT` `sql`, and `row` validator. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryArg`
```ts
import type { QueryArg, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryArg<string>, { readonly schema: StandardSchema<string>; readonly description?: string }> = true;
```
Single query argument declaration pairing a synchronous `StandardSchema` (decoding string input to [`QueryParam`](#queryparam)) with an optional usage `description`. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryArgInput`
```ts
import type { QueryArg, QueryArgInput } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryArgInput<{ readonly k: QueryArg<string> }>, { readonly k: string }> = true;
```
String-valued input map passed to [`bindQuery`](#bindquery) or `powers.read.query`, keyed by the query's declared arguments. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryArgs`
```ts
import type { QueryArg, QueryArgs } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryArgs, Readonly<Record<string, QueryArg>>> = true;
```
Readonly map of argument names to [`QueryArg`](#queryarg) declarations. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryBinding`
```ts
import type { QueryBinding, QueryParam, QueryRowIssue } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryBinding, { readonly ok: true; readonly sql: string; readonly params: Readonly<Record<string, QueryParam>> } | { readonly ok: false; readonly issues: readonly QueryRowIssue[] }> = true;
```
Discriminated result returned by [`bindQuery`](#bindquery) carrying either bound `sql` and `params` or validation `issues`. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryParam`
```ts
import type { QueryParam } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryParam, string | number | null> = true;
```
SQLite-bindable parameter scalar (`string | number | null`, finite numbers only) produced by decoding a [`QueryArg`](#queryarg). See [Query](../learn/05-versions-and-queries.md#query).

### `QueryRowIssue`
```ts
import type { QueryRowIssue, QueryRowIssuePath } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryRowIssue, { readonly message: string; readonly path?: QueryRowIssuePath | undefined }> = true;
```
Single argument or row decoding failure entry with `message` and optional [`QueryRowIssuePath`](#queryrowissuepath). See [Query](../learn/05-versions-and-queries.md#query).

### `QueryRowIssuePath`
```ts
import type { QueryRowIssuePath } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryRowIssuePath, readonly (PropertyKey | { readonly key: PropertyKey })[]> = true;
```
Standard Schema v1 issue path array attached to a [`QueryRowIssue`](#queryrowissue). See [Query](../learn/05-versions-and-queries.md#query).

### `QueryRowResult`
```ts
import type { QueryRowIssue, QueryRowResult } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryRowResult<number>, { readonly value: number; readonly issues?: undefined } | { readonly issues: readonly QueryRowIssue[] }> = true;
```
Validation result returned by [`QueryRowSchema`](#queryrowschema)'s `validate` function. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryRowSchema`
```ts
import type { QueryRowResult, QueryRowSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryRowSchema<number>, { readonly "~standard": { readonly version: 1; readonly vendor: string; readonly validate: (value: unknown) => QueryRowResult<number> | PromiseLike<QueryRowResult<number>> } }> = true;
```
Standard Schema v1 validator interface used to decode each SQLite row returned by a [`Query`](#query). See [Query](../learn/05-versions-and-queries.md#query).

### `CaseSpendRow`
```ts
import { CaseSpendRow } from "telar/std"; import type { QueryRowSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: [Eq<typeof CaseSpendRow, QueryRowSchema<CaseSpendRow>>, Eq<CaseSpendRow, { readonly share: "case" | "descendants" | "unattributed"; readonly role: string; readonly seat: string; readonly turns: number; readonly usd: number }>] = [true, true];
```
Standard Schema validator and row interface (`share`, `role`, `seat`, `turns`, `usd`) for [`caseSpend`](#casespend). See [Query](../learn/05-versions-and-queries.md#query) and [Trail](../learn/01-why-telar.md#trail).

### `CaseStoryRow`
```ts
import { CaseStoryRow } from "telar/std"; import type { QueryRowSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: [Eq<typeof CaseStoryRow, QueryRowSchema<CaseStoryRow>>, Eq<CaseStoryRow, { readonly seq: number; readonly id: string; readonly when: number; readonly kind: string; readonly who: string; readonly what: string; readonly why: string }>] = [true, true];
```
Standard Schema validator and row interface (`seq`, `id`, `when`, `kind`, `who`, `what`, `why`) for [`caseStory`](#casestory). See [Query](../learn/05-versions-and-queries.md#query) and [Trail](../learn/01-why-telar.md#trail).

### `CasesRow`
```ts
import { CasesRow } from "telar/std"; import type { CasePhase } from "telar/scenario"; import type { QueryRowSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: [Eq<typeof CasesRow, QueryRowSchema<CasesRow>>, Eq<CasesRow, { readonly case: string; readonly protocol: string; readonly state: string; readonly phase: CasePhase; readonly parent: string | null; readonly enteredAt: number; readonly timeInStateMs: number; readonly waitingOn: readonly string[] }>] = [true, true];
```
Standard Schema validator and row interface (`case`, `protocol`, `state`, `phase`, `parent`, `enteredAt`, `timeInStateMs`, `waitingOn`) for [`cases`](#cases). See [Query](../learn/05-versions-and-queries.md#query) and [Case](../learn/01-why-telar.md#case).

### `caseSpend`
```ts
import { caseSpend, type CaseSpendRow } from "telar/std"; import type { Query, QueryArg } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof caseSpend, Query<CaseSpendRow, { readonly case: QueryArg<string> }>> = true;
```
Standard [`case-spend`](#case-spend) query giving the spend on one case and its descendants by share, role and seat; requires a valid `c-<6+ digits>` `case` argument. See [Query](../learn/05-versions-and-queries.md#query) and [Trail](../learn/01-why-telar.md#trail).

### `caseStory`
```ts
import { caseStory, type CaseStoryRow } from "telar/std"; import type { Query, QueryArg } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof caseStory, Query<CaseStoryRow, { readonly case: QueryArg<string> }>> = true;
```
Standard `case-story` query listing one case's facts in append order as who, what, and why; requires a valid `c-<6+ digits>` `case` argument. See [Query](../learn/05-versions-and-queries.md#query) and [Trail](../learn/01-why-telar.md#trail).

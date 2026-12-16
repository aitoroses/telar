<a id="queries"></a>
# Queries and views

[Views](../learn/05-versions-and-queries.md#query) read an [installation](../learn/01-why-telar.md#installation)'s [trail](../learn/01-why-telar.md#trail) (`telar.trail/1`) without mutating it ([ADR 0038](../adr/0038-telar-runs-the-queries-an-installation-declares.md), [ADR 0043](../adr/0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md), [ADR 0066](../adr/0066-each-noun-has-a-list-a-describe-and-a-story-rendered-from-one-versioned-document.md)). For a walkthrough, see [Declare and test a query](../guides/declare-a-query.md). Run or list views from the team's configuration directory:

```sh
telar query
telar query <name> --help
telar query [--all] [--fields <cols>] [--match <text>] [--limit <n>] [--since <dur|date>] [--json] [--no-pager] <name> [<arg>...]
```

Bare `telar query` lists every declared view as `NAME  SUMMARY` (or `{"views":[...]}` with `--json`). `telar query <name> --help` prints per-view help built from its `summary`, `args`, `columns` (marking `json` columns as JSON-only), flags, and `examples`. Running `telar query <name>` renders the `telar.view/1` document ([schema](../design/telar.view.v1.schema.json)) as text by default (with `--json` printing `telar.view/1`, or `{"fields":[...],"rows":[...]}` when combined with `--fields`). On a TTY, selecting a `text` column with `--fields` pages tall output unless `--no-pager` is passed. With `--all`, `telar query` runs `<name>` read-only across every registered instance, attaches `"instance": "<name>"`, qualifies `case` columns as `<instance>/<case>`, and records skipped instances in `skipped`. Without `TELAR_SEAT`, a view reads the whole trail as the host. With `TELAR_SEAT` set, a single-instance view reads only that seat's view ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md) D2, D4); see [Multi-instance supervision](host.md#multi-instance-supervision-pause-and-resume) for cross-instance `TELAR_SEAT` rules:

- Under `telar query`, the SQL runs on an in-memory copy of the trail with the home trail unattached. Under `telar case` and `telar show` display sections, the SQL runs on the already-opened trail through scoped temporary views (`facts`, with `rowid` and `seq` semantics preserved) and temporary tables (`spec_artifacts`, empty `rules_artifacts`) while SQLite's authorizer denies direct reads of `main.*` tables, so queries over a target case never copy unrelated visible cases. Both expose only the `spec_artifacts` rows referenced by visible facts, the facts of the cases in the seat's view (excluding `child-ended` facts whose child is out of view and message facts of messages not delivered or withheld to this seat — the messages `telar show` gives it), and the case-less `seat-bound` and `seat-closed` facts of the seat and of the seats eligible for a case in its view.
- The read-model tables hold only the cases in the view, and `facts` only their facts. A case out of view reads the same as a case that does not exist.
- The installation module is loaded from the configuration directory the home records, so a seat can run a view from its own directory.

<a id="std-queries"></a><a id="case-spend"></a><a id="case-story"></a><a id="cases"></a><a id="casespend"></a><a id="casespendrow"></a><a id="casesrow"></a><a id="casestory"></a><a id="casestoryrow"></a>
## Std views

`telar/std` exports views that an installation lists in `defineInstallation({ views })`, like any view it declares. Telar runs only the views an installation lists, and std views get nothing a declared view does not. To list cases, use [`telar cases`](cli.md#telar-cases); for a case's history or cost, use [`telar case`](cli.md#telar-case) (`--story` and `cost`).

```ts
import { defineInstallation, type Installation } from "telar/spec";
import { judgmentAccuracy } from "telar/std";
declare const spec: () => Installation;

export const acme = defineInstallation({ name: "acme", views: [judgmentAccuracy], spec });
```

### judgment-accuracy

[`judgmentAccuracy`](std.md#judgmentaccuracy) (`name: "judgment-accuracy"`) queries judgment accuracy as [`JudgmentAccuracyRow`](std-types.md#judgmentaccuracyrow) rows.

### waived-findings

[`waivedFindings`](std.md#waivedfindings) (`name: "waived-findings"`) lists child findings on waived rounds as [`WaivedFindingRow`](std-types.md#waivedfindingrow) rows with each finding's case, text, and waiver reason.

### host-cost

[`hostCost`](std.md#hostcost) (`name: "host-cost"`) summarizes [host pass telemetry](host.md#host-pass-telemetry) by UTC hour as [`HostCostRow`](std-types.md#hostcostrow) rows (pass count, idle passes, facts replayed, runner spawns, and duration statistics) and supports `--since` over its `at` time column.

<a id="declaring-installation-queries"></a>
## Declaring installation views

Declare custom views with [`defineView`](#defineview) from `telar/spec` and list them in `defineInstallation({ views })`:

- `name`: matches `^[a-z][a-z0-9-]*$` and is unique within the installation.
- `summary`: short non-empty description printed by bare `telar query` and `telar query <name> --help`.
- `args` (optional): one entry per positional argument (`{ schema, completes?, description? }`). Each name matches `^[a-z][a-zA-Z0-9]*$`.
- `sql`: single read-only `SELECT` statement over [Trail](trail.md) (`PRAGMA query_only = ON`) naming each argument as `:<name>`.
- `row`: synchronous Standard Schema v1 decoding each row.
- `columns`: map assigning every row field one [`ColumnRole`](#columnrole) (`id`, `fact`, `case`, `title`, `text`, `state`, `role`, `enum`, `time`, `duration`, `money`, `count`, `ratio`, `link`, `refs`, `json`, or `{ fact: "<relation>" }`).
- `show`: 1 to 4 default columns including at least one `title` or `id` column and never a `json` column.
- `match` (optional): columns searched case-insensitively by `--match`; must name only `title` or `text` columns.
- `limit` (optional): default row bound (positive integer, defaults to `50`).
- `empty` (optional): message or [`guide`](spec-core.md#guide) template shown when 0 rows match; every placeholder must name a declared arg.
- `next` (optional): runnable follow-up commands printed after the list; every `<arg>` placeholder must name a declared arg.
- `examples` (optional): checked `telar query <name> ...` examples printed in `--help`.

`telar check` admits every declared view via [`admitView`](#admitview), validates every example through the CLI query parser and filter rules, and verifies column-role coverage for SQL output columns and introspectable row schemas; opaque `StandardSchema` row validators that add or rename fields at runtime are verified when rows decode in `telar test` and `telar query` (`MISSING_COLUMN_ROLE`). `telar test` runs the same admission checks (including SQL column-role coverage on zero-row views), executes every declared view on every scenario world and every `TrailProof`, and verifies the text render both ways against `telar.view/1` JSON.

```ts
import { defineInstallation, defineView, guide, type Installation, type StandardSchema, type ViewRowSchema } from "telar/spec";
declare const nonEmpty: StandardSchema<string>;
declare const countRow: ViewRowSchema<{ readonly kind: string; readonly n: number }>;
declare const spec: () => Installation;

const factsOf = defineView({
  name: "facts-of",
  summary: "Count facts of one kind",
  args: {
    kind: {
      schema: nonEmpty,
      description: "a fact kind, such as case-opened",
    },
  },
  sql: "SELECT :kind AS kind, COUNT(*) AS n FROM facts WHERE kind = :kind",
  row: countRow,
  columns: { kind: "id", n: "count" },
  show: ["kind", "n"],
  empty: guide`no facts of ${"kind"} yet`,
  next: ["telar cases --all"],
  examples: ["telar query facts-of case-opened"],
});

export const demo = defineInstallation({ name: "demo", spec, views: [factsOf] });
```

In TypeScript, [`bindView`](#bindview) decodes arguments synchronously into bound SQL and parameters, and [`decodeViewRows`](#decodeviewrows) validates rows and verifies every row key has a declared column role.

## The contract

[`checkView`](contract.md#checkview) from `telar/contract` checks §16.1 admission, argument binding, SQL parameter parity, row decoding, column role coverage, and determinism. Run it in your installation's unit tests against each view you declare, backed by `node:sqlite`.

```ts
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { checkView } from "telar/contract";
import { defineView, type StandardSchema, type ViewRowSchema } from "telar/spec";

const nonEmpty: StandardSchema<string> = {
  "~standard": { version: 1, vendor: "demo", validate: (v) => (typeof v === "string" && v.length > 0 ? { value: v } : { issues: [{ message: "non-empty" }] }) },
};
const countRow: ViewRowSchema<{ readonly kind: string; readonly n: number }> = {
  "~standard": { version: 1, vendor: "demo", validate: (v) => { const kind: unknown = typeof v === "object" && v !== null ? Reflect.get(v, "kind") : undefined; const n: unknown = typeof v === "object" && v !== null ? Reflect.get(v, "n") : undefined; return typeof kind === "string" && typeof n === "number" ? { value: { kind, n } } : { issues: [{ path: ["n"], message: "expected kind and n" }] }; } },
};
const factsOf = defineView({
  name: "facts-of",
  summary: "Count facts of one kind",
  args: { kind: { schema: nonEmpty, description: "a fact kind, such as case-opened" } },
  sql: "SELECT :kind AS kind, COUNT(*) AS n FROM facts WHERE kind = :kind",
  row: countRow,
  columns: { kind: "id", n: "count" },
  show: ["kind", "n"],
  examples: ["telar query facts-of case-opened"],
});

const db = new DatabaseSync(":memory:");
db.exec("CREATE TABLE facts (kind TEXT); INSERT INTO facts VALUES ('case-opened');");
assert.deepEqual(checkView(factsOf, {
  select: (sql, params) => db.prepare(sql).all(params),
  args: { kind: "case-opened" },
  rows: [{ kind: "case-opened", n: 1 }],
  invalidArgs: [{ args: { kind: "" }, path: ["kind"] }],
}), []);
```

| Rule | Holds when |
|---|---|
| `name` | the name matches `^[a-z][a-z0-9-]*$` |
| `admit` | every SDK admission rule passes (`summary`, `columns`, `show`, `match`, `limit`, `empty`, `next`); `telar check` and `telar test` validate `examples` through the CLI query parser |
| `args` | the fixture's args bind; each `invalidArgs` entry, a missing argument and an extra one are refused at their path |
| `params` | the SQL names exactly the declared arguments as `:<name>` |
| `rows` | the rows decode with `row`, every row field has a column role, and decoded rows equal `fixture.rows` (non-empty) |
| `pure` | two runs with the same args return the same rows |

## The read model

A view reads the engine's read model as five read-only tables beside the trail's `facts` and `spec_artifacts`. They are not stored facts: telar fills only the tables the SQL names, so a view that does not name them pays nothing for them. Installation queries open the read model through the [engine checkpoint](host.md#engine-checkpoint) (replaying zero facts on a warm checkpoint) and batch temp-table inserts in one transaction. telar fills `cases`, `debts` and `slot_queue` through the reader's `ReadScope`: every case for the host, and only the cases in the seat's view under `TELAR_SEAT`, so a case out of view stays absent ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md) D2). `cases` and `debts` mirror the `case` and `debt` shapes of `telar.show/1` ([schema](../design/telar.show.v1.schema.json)). `host_passes` is loaded lazily from [host pass telemetry](host.md#host-pass-telemetry) for the host and `view: "all"` seats (empty when no telemetry file exists, in in-memory scenario runs, or for scoped seats).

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
| `slot_queue` | `slot`, `case_id` | One row per visible case occupying or requesting a slot |
| | `reason` | `holding` occupies a slot. `wait`, `bound` and `prerequisite` block a candidate. Ready work is `eligible`, `full`, `reserved` or `preceded` by another ready case. Restricted readers see `waiting` for unavailable capacity |
| | `position` | One-based admission order among visible ready cases, otherwise `NULL` |
| | `ranked`, `expires_at_ms` | Explicit priority (1 or 0) and its optional UTC expiry, evaluated at the last engine input |
| | `since_ms` | UTC milliseconds when this case entered its current state |
| | `capacity`, `reserved` | Slot limit (`NULL` for unlimited) and openings reserved within the limit |
| | `used`, `idle_reserved` | Occupied openings and currently unused reserved openings, both `NULL` when any case is hidden |
| `host_passes` | `seq` | Monotonic pass sequence number |
| | `at_ms` | UTC millisecond timestamp when the pass finished |
| | `duration_ms` | Pass duration in milliseconds |
| | `facts_replayed` | Trail facts replayed during the pass |
| | `runner_spawns` | Runner calls (`wake`, `poll`, `end`) invoked during the pass |
| | `trail_head_seq` | Trail head sequence number at the end of the pass |

### Query cache

Tables embedded in `telar case` and both modes of `telar show` share this cache. They reuse rows only for the same principal, SQL, arguments and trail boundary. Standalone queries have separate entries. If the trail has advanced beyond the open snapshot, the section runs against that snapshot and skips the cache. Presentation and row validation still run on every read.

`telar query` stores materialized row results in a regenerable cache at `$XDG_STATE_HOME/telar/<name>/query-cache.sqlite` ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)). Each entry is keyed by the SHA-256 of canonical JSON over cache version, view name, SQL, bound parameters, principal, and trail boundary identity (`first_fact_digest`, `last_seq`, `last_fact_digest`). Only read-only statements whose result depends solely on those keyed inputs are cached: SQLite's authorizer must observe only trail and trail-derived tables (`facts`, `spec_artifacts`, `rules_artifacts`, `cases`, `debts`, `json_each`, `json_tree`) and deterministic functions. Queries reading `clock`, `host_passes`, or non-trail/pragma tables, and queries invoking any SQLite date/time function (`date`, `time`, `datetime`, `julianday`, `strftime`, `unixepoch`, `timediff`, `CURRENT_TIMESTAMP`, `CURRENT_DATE`, `CURRENT_TIME`) or volatile/host-dependent function (`random`, `randomblob`, `changes`, `last_insert_rowid`, `sqlite_*`) bypass the cache and run uncached. On a cache hit, `telar query` returns the cached rows without opening the read model or executing SQL; on a miss, it stores the result, prunes stale trail-head entries, and caps the table at 256 entries. Any corrupt, stale, or unwritable cache file falls back silently to uncached execution.

```sql
SELECT c.id, json_group_array(d.role) AS waitingOn
FROM cases c JOIN debts d ON d.case_id = c.id AND d.waiting
GROUP BY c.id
```

## Refusal codes

| Code | When |
| --- | --- |
| `NO_TRAIL` | `trail.sqlite` does not exist yet |
| `UNKNOWN_QUERY` | The installation does not list the view. `fix` suggests a declared view |
| `INVALID_QUERY_ARGS` | Wrong number of arguments, or an argument its schema refuses. `fix` gives the view's call shape |
| `INVALID_QUERY` | The SQL's `:<name>` parameters differ from the declared arguments |
| `INVALID_VIEW` | A view fails §16.1 admission (`show`, `match`, `empty`, `next`, `examples`, or column roles) |
| `MISSING_COLUMN_ROLE` | `telar check`, `telar test`, or row decoding sees a SQL or decoded row field with no role in `columns` |
| `UNKNOWN_FIELD` | `--fields` names a column the view does not declare (with a did-you-mean suggestion) |
| `JSON_ONLY_COLUMN` | `--fields` selects a `json`-role column in text mode (pass `--json`) |
| `NO_MATCH_COLUMNS` | `--match` is passed on a view that declares no `match` columns |
| `NO_TIME_COLUMN` | `--since` is passed on a view with no `time`-role column |
| `INVALID_SINCE` | `--since` cannot be parsed as a duration or ISO-8601 UTC date/timestamp |
| `QUERY_FAILED` | SQL error, write attempt, replay error, missing column role, or row decode error |

## API entries

### `ViewError`
```ts
import { ViewError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof ViewError>, [code: string, message: string]>, Eq<Flat<ViewError>, Flat<Omit<Error, "name"> & { readonly name: string; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "ViewError"`) thrown by [`defineView`](#defineview) (`INVALID_VIEW`) or [`decodeViewRows`](#decodeviewrows) (`ROW_DECODE_ERROR`, `MISSING_COLUMN_ROLE`). See [Query](../learn/05-versions-and-queries.md#query).

### `admitView`
```ts
import { admitView, type View, type ViewProblem } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof admitView, (view: View) => readonly ViewProblem[]> = true;
```
Checks a [`View`](#view) against SDK admission rules (`name`, `summary`, `args`, `sql`, `columns`, `show`, `match`, `limit`, `empty`, `next`) and returns all [`ViewProblem`](#viewproblem) violations; `telar check` and `telar test` validate `examples` through the CLI query parser. See [Query](../learn/05-versions-and-queries.md#query).

### `bindView`
```ts
import { bindView, type View, type ViewArgInput, type ViewArgs, type ViewBinding } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof bindView, <A extends ViewArgs>(view: View<unknown, A>, input: ViewArgInput<A>) => ViewBinding> = true;
```
Validates string caller arguments against `view.args` schemas synchronously and returns `{ ok: true, sql, params }` or `{ ok: false, issues }`. See [Query](../learn/05-versions-and-queries.md#query).

### `decodeViewRows`
```ts
import { decodeViewRows, type View } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof decodeViewRows, <Row>(view: View<Row>, rows: unknown) => readonly Row[]> = true;
```
Decodes a raw SQLite row array through `view.row` synchronously and verifies every decoded row field has a role in `view.columns`, throwing [`ViewError`](#viewerror) (`ROW_DECODE_ERROR` or `MISSING_COLUMN_ROLE`) on failure. See [Query](../learn/05-versions-and-queries.md#query).

### `defineView`
```ts
import { defineView, type ColumnRole, type Guide, type NoViewArgs, type View, type ViewArgs, type ViewRowSchema } from "telar/spec";
defineView satisfies {
  <Row>(view: { readonly name: string; readonly summary: string; readonly sql: string; readonly row: ViewRowSchema<Row>; readonly columns: Readonly<Record<string, ColumnRole>>; readonly show: readonly string[]; readonly match?: readonly string[]; readonly limit?: number; readonly empty?: Guide | string; readonly next?: readonly string[]; readonly examples?: readonly string[] }): View<Row, NoViewArgs>;
  <Row, A extends ViewArgs>(view: { readonly name: string; readonly summary: string; readonly args: A; readonly sql: string; readonly row: ViewRowSchema<Row>; readonly columns: Readonly<Record<string, ColumnRole>>; readonly show: readonly string[]; readonly match?: readonly string[]; readonly limit?: number; readonly empty?: Guide | string; readonly next?: readonly string[]; readonly examples?: readonly string[] }): View<Row, A>;
};
```
Declares a frozen read-only [`View`](#view) over the trail with column roles, default `show` columns, optional `match`, `limit` (default 50), `empty`, `next`, and `examples`. See [Query](../learn/05-versions-and-queries.md#query).

### `viewMeta`
```ts
import { viewMeta, type View, type ViewMeta } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof viewMeta, (view: View) => ViewMeta> = true;
```
Extracts the serializable [`ViewMeta`](#viewmeta-1) description (name, summary, ordered args, column roles, show, match, limit, empty, next, examples) exposed by `install:views`. See [Query](../learn/05-versions-and-queries.md#query).

### `ColumnRelation`
```ts
import type { ColumnRelation } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ColumnRelation, { readonly fact: string }> = true;
```
Fact-relation column role (`{ fact: "<label>" }`, such as `{ fact: "replaces" }`) rendered as a prefix on the row's `title` column. See [Query](../learn/05-versions-and-queries.md#query).

### `ColumnRole`
```ts
import type { ColumnRelation, ColumnRole, ScalarColumnRole } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ColumnRole, ScalarColumnRole | ColumnRelation> = true;
```
Union of [`ScalarColumnRole`](#scalarcolumnrole) and [`ColumnRelation`](#columnrelation) describing how telar renders and validates a view column. See [Query](../learn/05-versions-and-queries.md#query).

### `NoViewArgs`
```ts
import type { NoViewArgs } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NoViewArgs, Readonly<Record<string, never>>> = true;
```
Empty argument map type for a [`View`](#view) that takes no positional CLI arguments. See [Query](../learn/05-versions-and-queries.md#query).

### `ScalarColumnRole`
```ts
import type { ScalarColumnRole } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ScalarColumnRole, "id" | "fact" | "case" | "title" | "text" | "state" | "role" | "enum" | "time" | "duration" | "money" | "count" | "ratio" | "link" | "refs" | "json"> = true;
```
The sixteen built-in scalar column roles telar renders generically in `telar.view/1` views. See [Query](../learn/05-versions-and-queries.md#query).

### `View`
```ts
import type { ColumnRole, View, ViewArg, ViewRowSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<View<number, { readonly k: ViewArg<string> }>, { readonly name: string; readonly summary: string; readonly args: { readonly k: ViewArg<string> }; readonly sql: string; readonly row: ViewRowSchema<number>; readonly columns: Readonly<Record<string, ColumnRole>>; readonly show: readonly string[]; readonly match: readonly string[]; readonly limit: number; readonly empty?: string; readonly next: readonly string[]; readonly examples: readonly string[] }> = true;
```
Declared view shape holding `name`, `summary`, `args`, read-only `SELECT` `sql`, `row` validator, `columns` role map, `show`, `match`, `limit`, `empty`, `next`, and `examples`. See [Query](../learn/05-versions-and-queries.md#query).

### `ViewArg`
```ts
import type { StandardSchema, ViewArg, ViewCompletes } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewArg<string>, { readonly schema: StandardSchema<string>; readonly completes?: ViewCompletes; readonly description?: string }> = true;
```
Single view argument declaration pairing a synchronous `StandardSchema` (decoding string input to [`ViewParam`](#viewparam)) with optional [`ViewCompletes`](#viewcompletes) and usage `description`. See [Query](../learn/05-versions-and-queries.md#query).

### `ViewArgInput`
```ts
import type { ViewArg, ViewArgInput } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewArgInput<{ readonly k: ViewArg<string> }>, { readonly k: string }> = true;
```
String-valued input map passed to [`bindView`](#bindview) or `powers.read.query`, keyed by the view's declared arguments. See [Query](../learn/05-versions-and-queries.md#query).

### `ViewArgs`
```ts
import type { ViewArg, ViewArgs } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewArgs, Readonly<Record<string, ViewArg>>> = true;
```
Readonly map of argument names to [`ViewArg`](#viewarg) declarations. See [Query](../learn/05-versions-and-queries.md#query).

### `ViewBinding`
```ts
import type { ViewBinding, ViewParam, ViewRowIssue } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewBinding, { readonly ok: true; readonly sql: string; readonly params: Readonly<Record<string, ViewParam>> } | { readonly ok: false; readonly issues: readonly ViewRowIssue[] }> = true;
```
Discriminated result returned by [`bindView`](#bindview) carrying either bound `sql` and `params` or validation `issues`. See [Query](../learn/05-versions-and-queries.md#query).

### `ViewCompletes`
```ts
import type { ViewCompletes } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewCompletes, "case" | "seat" | "role" | "fact" | readonly string[]> = true;
```
Completion source declared on a [`ViewArg`](#viewarg): one of `"case"`, `"seat"`, `"role"`, `"fact"`, or a static list of allowed enum values. See [Query](../learn/05-versions-and-queries.md#query).

### `ViewMeta`
```ts
import type { ColumnRole, ViewCompletes, ViewMeta } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewMeta, { readonly name: string; readonly summary: string; readonly args: readonly { readonly name: string; readonly completes?: ViewCompletes; readonly description?: string }[]; readonly columns: Readonly<Record<string, ColumnRole>>; readonly show: readonly string[]; readonly match: readonly string[]; readonly limit: number; readonly empty?: string; readonly next: readonly string[]; readonly examples: readonly string[] }> = true;
```
Serializable metadata for a declared [`View`](#view), returned by [`viewMeta`](#viewmeta) and `install:views`. See [Query](../learn/05-versions-and-queries.md#query).

### `ViewParam`
```ts
import type { ViewParam } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewParam, string | number | null> = true;
```
SQLite-bindable parameter scalar (`string | number | null`, finite numbers only) produced by decoding a [`ViewArg`](#viewarg). See [Query](../learn/05-versions-and-queries.md#query).

### `ViewProblem`
```ts
import type { ViewProblem } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewProblem, { readonly path: string; readonly message: string; readonly fix: string }> = true;
```
Admission violation returned by [`admitView`](#admitview), carrying the failing `path`, `message`, and `fix`. See [Query](../learn/05-versions-and-queries.md#query).

### `ViewRowIssue`
```ts
import type { ViewRowIssue, ViewRowIssuePath } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewRowIssue, { readonly message: string; readonly path?: ViewRowIssuePath | undefined }> = true;
```
Single argument or row decoding failure entry with `message` and optional [`ViewRowIssuePath`](#viewrowissuepath). See [Query](../learn/05-versions-and-queries.md#query).

### `ViewRowIssuePath`
```ts
import type { ViewRowIssuePath } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewRowIssuePath, readonly (PropertyKey | { readonly key: PropertyKey })[]> = true;
```
Standard Schema v1 issue path array attached to a [`ViewRowIssue`](#viewrowissue). See [Query](../learn/05-versions-and-queries.md#query).

### `ViewRowResult`
```ts
import type { ViewRowIssue, ViewRowResult } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewRowResult<number>, { readonly value: number; readonly issues?: undefined } | { readonly issues: readonly ViewRowIssue[] }> = true;
```
Validation result returned by [`ViewRowSchema`](#viewrowschema)'s `validate` function. See [Query](../learn/05-versions-and-queries.md#query).

### `ViewRowSchema`
```ts
import type { ViewRowResult, ViewRowSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewRowSchema<number>, { readonly "~standard": { readonly version: 1; readonly vendor: string; readonly validate: (value: unknown) => ViewRowResult<number> | PromiseLike<ViewRowResult<number>> } }> = true;
```
Standard Schema v1 validator interface used to decode each SQLite row returned by a [`View`](#view). See [Query](../learn/05-versions-and-queries.md#query).

### `QueryError`
```ts
import { QueryError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof QueryError>, [code: string, message: string]>, Eq<Flat<QueryError>, Flat<Omit<Error, "name"> & { readonly name: string; readonly code: string }>>] = [true, true];
```
Deprecated (use [`ViewError`](#viewerror)). Typed refusal (`name: "QueryError"`) thrown by [`defineQuery`](#definequery) (`INVALID_QUERY`) or [`decodeQueryRows`](#decodequeryrows) (`ROW_DECODE_ERROR`). See [Query](../learn/05-versions-and-queries.md#query).

### `bindQuery`
```ts
import { bindQuery, type Query, type QueryArgInput, type QueryArgs, type QueryBinding } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof bindQuery, <A extends QueryArgs>(query: Query<unknown, A>, input: QueryArgInput<A>) => QueryBinding> = true;
```
Deprecated (use [`bindView`](#bindview)). Validates string caller arguments against `query.args` schemas synchronously and returns `{ ok: true, sql, params }` or `{ ok: false, issues }`. See [Query](../learn/05-versions-and-queries.md#query).

### `decodeQueryRows`
```ts
import { decodeQueryRows, type Query } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof decodeQueryRows, <Row>(query: Query<Row>, rows: unknown) => readonly Row[]> = true;
```
Deprecated (use [`decodeViewRows`](#decodeviewrows)). Decodes a raw SQLite row array through `query.row` synchronously, throwing [`QueryError`](#queryerror) (`ROW_DECODE_ERROR`) on failure. See [Query](../learn/05-versions-and-queries.md#query).

### `defineQuery`
```ts
import { defineQuery, type NoQueryArgs, type Query, type QueryArgs, type QueryRowSchema } from "telar/spec";
defineQuery satisfies {
  <Row>(query: { readonly name: string; readonly sql: string; readonly row: QueryRowSchema<Row> }): Query<Row, NoQueryArgs>;
  <Row, A extends QueryArgs>(query: { readonly name: string; readonly args: A; readonly sql: string; readonly row: QueryRowSchema<Row> }): Query<Row, A>;
};
```
Deprecated (use [`defineView`](#defineview)). Declares a frozen read-only [`Query`](#query) over the trail for legacy `defineInstallation({ queries })` declarations. See [Query](../learn/05-versions-and-queries.md#query).

### `NoQueryArgs`
```ts
import type { NoQueryArgs } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NoQueryArgs, Readonly<Record<string, never>>> = true;
```
Deprecated (use [`NoViewArgs`](#noviewargs)). Empty argument map type for a [`Query`](#query) that takes no positional CLI arguments. See [Query](../learn/05-versions-and-queries.md#query).

### `Query`
```ts
import type { Query, QueryArg, QueryRowSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Query<number, { readonly k: QueryArg<string> }>, { readonly name: string; readonly args: { readonly k: QueryArg<string> }; readonly sql: string; readonly row: QueryRowSchema<number> }> = true;
```
Deprecated (use [`View`](#view)). Legacy declared query shape holding `name`, `args`, read-only `SELECT` `sql`, and `row` validator. [`View`](#view) structurally satisfies `Query`. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryArg`
```ts
import type { QueryArg, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryArg<string>, { readonly schema: StandardSchema<string>; readonly description?: string }> = true;
```
Deprecated (use [`ViewArg`](#viewarg)). Single query argument declaration pairing a synchronous `StandardSchema` (decoding string input to [`QueryParam`](#queryparam)) with an optional usage `description`. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryArgInput`
```ts
import type { QueryArg, QueryArgInput } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryArgInput<{ readonly k: QueryArg<string> }>, { readonly k: string }> = true;
```
Deprecated (use [`ViewArgInput`](#viewarginput)). String-valued input map passed to [`bindQuery`](#bindquery) or `powers.read.query`, keyed by the query's declared arguments. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryArgs`
```ts
import type { QueryArg, QueryArgs } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryArgs, Readonly<Record<string, QueryArg>>> = true;
```
Deprecated (use [`ViewArgs`](#viewargs)). Readonly map of argument names to [`QueryArg`](#queryarg) declarations. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryBinding`
```ts
import type { QueryBinding, QueryParam, QueryRowIssue } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryBinding, { readonly ok: true; readonly sql: string; readonly params: Readonly<Record<string, QueryParam>> } | { readonly ok: false; readonly issues: readonly QueryRowIssue[] }> = true;
```
Deprecated (use [`ViewBinding`](#viewbinding)). Discriminated result returned by [`bindQuery`](#bindquery) carrying either bound `sql` and `params` or validation `issues`. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryParam`
```ts
import type { QueryParam } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryParam, string | number | null> = true;
```
Deprecated (use [`ViewParam`](#viewparam)). SQLite-bindable parameter scalar (`string | number | null`, finite numbers only) produced by decoding a [`QueryArg`](#queryarg). See [Query](../learn/05-versions-and-queries.md#query).

### `QueryRowIssue`
```ts
import type { QueryRowIssue, QueryRowIssuePath } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryRowIssue, { readonly message: string; readonly path?: QueryRowIssuePath | undefined }> = true;
```
Deprecated (use [`ViewRowIssue`](#viewrowissue)). Single argument or row decoding failure entry with `message` and optional [`QueryRowIssuePath`](#queryrowissuepath). See [Query](../learn/05-versions-and-queries.md#query).

### `QueryRowIssuePath`
```ts
import type { QueryRowIssuePath } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryRowIssuePath, readonly (PropertyKey | { readonly key: PropertyKey })[]> = true;
```
Deprecated (use [`ViewRowIssuePath`](#viewrowissuepath)). Standard Schema v1 issue path array attached to a [`QueryRowIssue`](#queryrowissue). See [Query](../learn/05-versions-and-queries.md#query).

### `QueryRowResult`
```ts
import type { QueryRowIssue, QueryRowResult } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryRowResult<number>, { readonly value: number; readonly issues?: undefined } | { readonly issues: readonly QueryRowIssue[] }> = true;
```
Deprecated (use [`ViewRowResult`](#viewrowresult)). Validation result returned by [`QueryRowSchema`](#queryrowschema)'s `validate` function. See [Query](../learn/05-versions-and-queries.md#query).

### `QueryRowSchema`
```ts
import type { QueryRowResult, QueryRowSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<QueryRowSchema<number>, { readonly "~standard": { readonly version: 1; readonly vendor: string; readonly validate: (value: unknown) => QueryRowResult<number> | PromiseLike<QueryRowResult<number>> } }> = true;
```
Deprecated (use [`ViewRowSchema`](#viewrowschema)). Standard Schema v1 validator interface used to decode each SQLite row returned by a [`Query`](#query). See [Query](../learn/05-versions-and-queries.md#query).

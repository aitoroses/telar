# Queries

Queries read an installation's trail (`telar.trail/1`) without mutating it ([ADR 0038](../adr/0038-telar-runs-the-queries-an-installation-declares.md), [ADR 0043](../adr/0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)). Run any query from the team's configuration directory:

```sh
telar query [--all] [--json] <name> [<arg>...]
```

Every single-instance query prints `{"query":"<name>","rows":[...]}` on stdout (target another registered instance with `-i <instance>` before `query`). With `--all`, `telar query` runs `<name>` read-only across every registered instance, attaching `"instance": "<name>"` to each row and isolating per-instance skips or load faults (`NO_TRAIL`, `UNKNOWN_QUERY`, `INVALID_REGISTRATION`, `TRAIL_ERROR`, `CONFIG_NOT_FOUND`, `CONFIG_ERROR`, `QUERY_FAILED`) into `skipped` without aborting healthy instances; it prints an aligned table on a TTY and `{"query":"<name>","rows":[...],"skipped":[...]}` when piped or given `--json`. Without `TELAR_SEAT`, a query reads the whole trail as the host. With `TELAR_SEAT` set, a single-instance query reads only that seat's view ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md) D2, D4); see [Multi-instance supervision](host.md#multi-instance-supervision-pause-and-resume) for cross-instance `TELAR_SEAT` rules:

- The SQL runs on an in-memory copy of the trail; the home trail is not attached. The copy holds every `spec_artifacts` row and the facts of the cases in the seat's view, except a `child-ended` fact whose child is out of view and the message facts of messages not delivered or withheld to this seat (the messages `telar show` gives it). It also holds the case-less `seat-bound` and `seat-closed` facts of the seat and of the seats eligible for a case in its view.
- The read-model tables hold only the cases in the view, and `facts` only their facts, so the std `cases` and `case-story` queries do too. A case out of view reads the same as a case that does not exist.
- The installation module is loaded from the configuration directory the home records, so a seat can run a query from its own directory.

## Std queries

`telar/std` exports queries that an installation lists in `defineInstallation({ queries })`, like any query it declares. Telar runs only the queries an installation lists, and std queries get nothing a declared query does not. `telar/std` also exports their row schemas, `CasesRow` and `CaseStoryRow`, as Standard Schema v1 validators.

```ts
import { defineInstallation } from "telar/spec";
import { caseStory, cases, judgmentAccuracy } from "telar/std";

export const acme = defineInstallation({ name: "acme", queries: [cases, caseStory, judgmentAccuracy] /* , ... */ });
```

### `cases`

`telar query cases` lists every case on the trail in case-id order. It reads the `cases`, `debts` and `clock` tables of [the read model](#the-read-model).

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

### `case-story <case>`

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

### `judgment-accuracy`

`judgmentAccuracy` (`name: "judgment-accuracy"`) counts, per question, version and rung, the labelled, confirmed and unlabelled confident answers, and computes accuracy.

## Declaring installation queries

Declare custom queries with `defineQuery({ name, args, sql, row })` from `telar/spec` and list them in `defineInstallation({ queries })`:

- `name`: matches `^[a-z][a-z0-9-]*$` and is unique within the installation.
- `args` (optional): one entry per argument, in the order the CLI takes them. Each name matches `^[a-z][a-zA-Z0-9]*$`. Each entry is `{ schema, description? }`: `schema` is a Standard Schema v1 that decodes the string a caller gives into a string, a finite number or `null`, and `description` is shown when a call is refused.
- `sql`: single read-only `SELECT` statement over [Trail](trail.md) (`PRAGMA query_only = ON`). It names each argument as `:<name>`. Telar refuses the query (`INVALID_QUERY`) when the SQL names a parameter that is not a declared argument, or a declared argument that the SQL never names.
- `row`: Standard Schema v1 decoding each row synchronously (pass an Effect schema through `Schema.toStandardSchemaV1`).

```ts
import * as Schema from "effect/Schema";
import { defineInstallation, defineQuery } from "telar/spec";

const factsOf = defineQuery({
  name: "facts-of",
  args: {
    kind: {
      schema: Schema.toStandardSchemaV1(Schema.NonEmptyString),
      description: "a fact kind, such as case-opened",
    },
  },
  sql: "SELECT COUNT(*) AS n FROM facts WHERE kind = :kind",
  row: Schema.toStandardSchemaV1(Schema.Struct({ n: Schema.Number })),
});

export const demo = defineInstallation({ name: "demo", spec, queries: [factsOf] });
```

`telar query facts-of case-opened` runs it. A wrong call is refused with the query's call shape in `fix`, `telar query facts-of <kind> (<kind>: a fact kind, such as case-opened)`, and `telar query <unknown>` lists every declared query that way.

In TypeScript, `bindQuery(query, { kind: "case-opened" })` decodes the arguments the same way and returns the SQL and its named parameters, or the issues, each with the argument's path.

## The contract

`checkQuery(query, fixture)` from `telar/contract` returns the violations of the query contract, empty when it holds. std runs it on `cases`, `caseStory` and `judgmentAccuracy`. Run it in your installation's tests against each query you declare. `select` runs one statement on a trail you build, so the suite needs no runtime of its own. Back it with `node:sqlite`, which refuses a named parameter the SQL does not name.

```ts
import { DatabaseSync } from "node:sqlite";
import { checkQuery } from "telar/contract";

const db = new DatabaseSync(":memory:"); // create facts and insert the rows the query reads
expect(checkQuery(factsOf, {
  select: (sql, params) => db.prepare(sql).all(params),
  args: { kind: "case-opened" },
  rows: [{ n: 1 }],
  invalidArgs: [{ args: { kind: "" }, path: ["kind"] }],
})).toEqual([]);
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

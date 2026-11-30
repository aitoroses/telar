# Queries

Queries read an installation's trail (`telar.trail/1`) without mutating it ([ADR 0038](../adr/0038-telar-runs-the-queries-an-installation-declares.md), [ADR 0043](../adr/0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)). Run any query from the team's configuration directory:

```sh
telar show <query> [<arg>...]
```

Every query prints `{"query":"<name>","rows":[...]}` on stdout. Queries are refused when `TELAR_SEAT` is set (`QUERY_NEEDS_HOST`), because a query reads the whole trail rather than one seat's view.

## Built-in std queries

Every installation gets two built-in std queries automatically, without declaring them in `defineInstallation({ queries })`. Both open the installation's trail read-only and replay it through the engine. Their row schemas (`CasesRow` and `CaseStoryRow`) are exported from `telar/spec` as Standard Schema v1 validators alongside `defineQuery`.

### `cases`

`telar show cases` lists every case on the trail in case-id order.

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

### `case-story <case-id>`

`telar show case-story <case-id>` lists every fact recorded for one case (`facts.case_id = <case-id>`) in append order, or an empty `rows` array when the case has no facts.

| Field | Type | Meaning |
| --- | --- | --- |
| `seq` | `integer` | Trail append sequence number |
| `id` | `string` | Fact identifier (`f-000001`) |
| `when` | `integer` | Fact timestamp in Unix milliseconds |
| `kind` | `string` | Fact kind from [Trail](trail.md) |
| `who` | `string` | Role and seat (when known) or provenance source |
| `what` | `string` | Summary of what the fact recorded |
| `why` | `string` | Trigger, step, origin, reason, or provenance method |

## Optional std queries

`telar/std` exports protocol-specific queries that an installation opts into via `defineInstallation({ queries })`:

- `judgmentAccuracy` (`name: "judgment-accuracy"`): per question, version, and rung, counts labelled, confirmed, and unlabelled confident answers and computes accuracy.

## Declaring installation queries

Declare custom queries with `defineQuery({ name, sql, row })` from `telar/spec` and list them in `defineInstallation({ queries })`:

- `name`: matches `^[a-z][a-z0-9-]*$`, unique, and must not reuse reserved built-in names (`cases`, `case-story`).
- `sql`: single read-only `SELECT` statement over [Trail](trail.md) (`PRAGMA query_only = ON`).
- `row`: Standard Schema v1 decoding each row synchronously (pass an Effect schema through `Schema.toStandardSchemaV1`).

```ts
import * as Schema from "effect/Schema";
import { defineInstallation, defineQuery } from "telar/spec";

const factCount = defineQuery({
  name: "fact-count",
  sql: "SELECT COUNT(*) AS n FROM facts",
  row: Schema.toStandardSchemaV1(Schema.Struct({ n: Schema.Number })),
});

export const demo = defineInstallation({ name: "demo", spec, queries: [factCount] });
```

## Refusal codes

| Code | When |
| --- | --- |
| `QUERY_NEEDS_HOST` | `TELAR_SEAT` is set |
| `NO_TRAIL` | `trail.sqlite` does not exist yet |
| `UNKNOWN_QUERY` | Query is neither built-in nor declared by the installation |
| `INVALID_QUERY_ARGS` | Wrong number of arguments for the query |
| `INVALID_CASE` | Argument to `case-story` is not a valid case identifier |
| `QUERY_FAILED` | SQL error, write attempt, replay error, or row decode error |

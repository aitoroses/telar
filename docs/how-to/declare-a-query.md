# How to declare and test a query

This guide walks through declaring a named read-only query over `telar.trail/1`, proving its SQL on a trail a scenario produces with `telar test`, and running it against a live trail with `telar query <name>`. See [Queries](../reference/queries.md) and [Trail](../reference/trail.md) for the full contract.

## 1. Define the row schema and SQL

Declare each query with `defineQuery({ name, sql, row })` from `telar/spec`. Pass an Effect schema through `Schema.toStandardSchemaV1` so `telar` validates every returned row synchronously:

```ts
import * as Schema from "effect/Schema";
import { scenario } from "telar/scenario";
import { defineInstallation, defineQuery } from "telar/spec";

const ClosedByProtocolRow = Schema.Struct({
  protocol: Schema.NonEmptyString,
  closed: Schema.Number,
});

export const closedByProtocol = defineQuery({
  name: "closed-by-protocol",
  sql: `
    SELECT json_extract(o.payload, '$.protocol') AS protocol,
           COUNT(*) AS closed
    FROM facts c
    JOIN facts o ON o.case_id = c.case_id AND o.kind = 'case-opened'
    WHERE c.kind = 'case-closed'
    GROUP BY protocol
    ORDER BY protocol
  `,
  row: Schema.toStandardSchemaV1(ClosedByProtocolRow),
});
```

Besides `facts`, a query can read the engine's read model: the `cases`, `debts` and `clock` tables, which telar fills from a replay only when the SQL names them ([The read model](../reference/queries.md#the-read-model)). The std `cases` query in `telar/std` is written that way.

Names must match `^[a-z][a-z0-9-]*$` and be unique within the installation. Queries run under `PRAGMA query_only = ON`, so write statements and multi-statement SQL are refused.

To take an argument, declare it in `args` and name it in the SQL as `:<name>`. Each argument's schema decodes the string the caller gives:

```ts
export const closedOf = defineQuery({
  name: "closed-of",
  args: {
    protocol: {
      schema: Schema.toStandardSchemaV1(Schema.NonEmptyString),
      description: "a protocol name, such as request",
    },
  },
  sql: `
    SELECT COUNT(*) AS closed
    FROM facts c
    JOIN facts o ON o.case_id = c.case_id AND o.kind = 'case-opened'
    WHERE c.kind = 'case-closed' AND json_extract(o.payload, '$.protocol') = :protocol
  `,
  row: Schema.toStandardSchemaV1(Schema.Struct({ closed: Schema.Number })),
});
```

`telar query closed-of request` runs it. `telar query closed-of` is refused with `INVALID_QUERY_ARGS` and the fix `Run telar query closed-of <protocol> (<protocol>: a protocol name, such as request).`

## 2. Register the query and prove it on a scenario trail

Register the query in `defineInstallation({ queries })` and add a `TrailProof` in `test` that runs it on the trail a scenario produces. A proof names the query and its `args`, and `rows` are the decoded rows it must return:

```ts
export const demo = defineInstallation({
  name: "demo",
  spec: buildSpec,
  queries: [closedByProtocol, closedOf],
  test: (_cfg, spec) => [
    {
      scenario: scenario({
        id: "demo/request-closed",
        title: "closes one request",
        stories: ["story-1"],
        spec,
        world: { clockStart: "2026-01-01T00:00:00Z" },
      })
        .open("$r", { protocol: request, data: { title: "Ship v1" } })
        .bindSeat("$rev", { binding: "case", role: reviewer, case: "$r" })
        .answer({ case: "$r", seat: "$rev", payload: { approved: true, note: "Ready" } })
        .build(),
      proofs: [
        { query: closedByProtocol, rows: [{ protocol: "request", closed: 1 }] },
        { query: closedOf, args: { protocol: "request" }, rows: [{ closed: 1 }] },
      ],
    },
  ],
});
```

## 3. Check the query's contract in a unit test

`checkQuery` from `telar/contract` checks what a proof does not: that a missing, extra or refused argument is refused at its path, that the SQL names exactly the declared arguments, and that two runs return the same rows. Run it against a small trail in `node:sqlite`, which needs no telar runtime:

```ts
import { DatabaseSync } from "node:sqlite";
import { checkQuery } from "telar/contract";

const db = new DatabaseSync(":memory:");
db.exec(`
  CREATE TABLE facts (case_id TEXT, kind TEXT, payload TEXT);
  INSERT INTO facts VALUES ('c-000001', 'case-opened', '{"protocol":"request"}'),
                           ('c-000001', 'case-closed', '{}');
`);

expect(checkQuery(closedOf, {
  select: (sql, params) => db.prepare(sql).all(params),
  args: { protocol: "request" },
  rows: [{ closed: 1 }],
  invalidArgs: [{ args: { protocol: "" }, path: ["protocol"] }],
})).toEqual([]);
```

An empty array means the contract holds. Otherwise each violation names its rule (`name`, `args`, `params`, `rows` or `pure`); see [The contract](../reference/queries.md#the-contract).

## 4. Run the proof and query a live trail

Verify the scenario and its SQL proof from the team's configuration directory:

```sh
telar test
```

`telar test` replays the scenario trail, runs each proof's query read-only on the resulting SQLite database as `telar query` runs it (bind the args, select, decode with `row`), and fails if the decoded rows differ. A proof's query must be listed in `queries`.

To prove that a check bites, return a mutant beside it: `{ scenario, failsWith: "<text>" }`. A test with `failsWith` takes no proofs. It holds only if the scenario fails and its failure output contains the text. Name the refusal code when the failure has one, for example `[UNBOUNDED_CYCLE]`. `telar explore` skips it.

Against a live trail created by `telar host`, run the declared query. Without `TELAR_SEAT` it reads the whole trail; with `TELAR_SEAT` it reads only that seat's view. To list cases or follow one case, list the std queries `cases` and `caseStory` from `telar/std` in `queries` as well.

```sh
telar query closed-by-protocol
```

```json
{"query":"closed-by-protocol","rows":[{"closed":1,"protocol":"request"}]}
```

If a trail schema change or SQL typo produces a column that violates `ClosedByProtocolRow`, `telar query` fails with `QUERY_FAILED` (`ROW_DECODE_ERROR`) naming the row index and field path.

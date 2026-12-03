<a id="how-to-declare-and-test-a-query"></a>
# Declare and test a query

Declare a read-only [query](../learn/05-versions-and-queries.md#query) over the [trail](../learn/01-why-telar.md#trail), prove its SQL with [`checkQuery`](../reference/contract.md#checkquery) and [`telar test`](../reference/cli.md#telar-test), and run it with [`telar query`](../reference/cli.md#telar-query).

## What it assumes

- [01. Why telar](../learn/01-why-telar.md) — installations, trails, cases, and protocols.
- [05. Versions and queries](../learn/05-versions-and-queries.md#query) — queries and scenarios.
- [Build an installation](../quickstart/build-an-installation.md#4-build-a-release-bundle) — the `telar` SDK alias installed and Node 22.18+ (or 24+) to run TypeScript contract proofs.

## 1. Define the row schema and SQL

Declare each query with [`defineQuery`](../reference/queries.md#definequery), supplying synchronous [`StandardSchema`](../reference/spec-wire-types.md#standardschema) v1 validators for `row` and any `args` bound in SQL as `:<name>` ([Declaring installation queries](../reference/queries.md#declaring-installation-queries), [The read model](../reference/queries.md#the-read-model), [Trail](../reference/trail.md)).

```ts
import { defineQuery, type StandardSchema } from "telar/spec";

const schema = <T>(validate: StandardSchema<T>["~standard"]["validate"]): StandardSchema<T> => ({ "~standard": { version: 1, vendor: "demo", validate } });
const nonEmpty = schema<string>((raw) => (typeof raw === "string" && raw.length > 0 ? { value: raw } : { issues: [{ message: "must be non-empty" }] }));
const closedByProtocolRow = schema<{ readonly protocol: string; readonly closed: number }>((raw) => {
  if (typeof raw !== "object" || raw === null) return { issues: [{ message: "row must be an object" }] };
  const [protocol, closed] = [Reflect.get(raw, "protocol"), Reflect.get(raw, "closed")];
  if (typeof protocol !== "string" || protocol.length === 0) return { issues: [{ path: ["protocol"], message: "must be non-empty" }] };
  if (typeof closed !== "number" || !Number.isFinite(closed)) return { issues: [{ path: ["closed"], message: "must be a number" }] };
  return { value: { protocol, closed } };
});
const closedCountRow = schema<{ readonly closed: number }>((raw) => {
  const closed: unknown = typeof raw === "object" && raw !== null ? Reflect.get(raw, "closed") : undefined;
  return typeof closed === "number" && Number.isFinite(closed) ? { value: { closed } } : { issues: [{ path: ["closed"], message: "must be a number" }] };
});

export const closedByProtocol = defineQuery({
  name: "closed-by-protocol",
  sql: `SELECT json_extract(o.payload, '$.protocol') AS protocol, COUNT(*) AS closed
        FROM facts c JOIN facts o ON o.case_id = c.case_id AND o.kind = 'case-opened'
        WHERE c.kind = 'case-closed' GROUP BY protocol ORDER BY protocol`,
  row: closedByProtocolRow,
});
export const closedOf = defineQuery({
  name: "closed-of",
  args: { protocol: { schema: nonEmpty, description: "a protocol name, such as request" } },
  sql: `SELECT COUNT(*) AS closed
        FROM facts c JOIN facts o ON o.case_id = c.case_id AND o.kind = 'case-opened'
        WHERE c.kind = 'case-closed' AND json_extract(o.payload, '$.protocol') = :protocol`,
  row: closedCountRow,
});
```

<a id="3-check-the-querys-contract-in-a-unit-test"></a>
## 2. Prove the query contract in a unit test

Save a Node test module (`query.test.ts`), separate from the QuickJS installation module, and run [`checkQuery`](../reference/contract.md#checkquery) against an in-memory `node:sqlite` database ([The contract](../reference/queries.md#the-contract)).

```ts
// fold-start
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { checkQuery } from "telar/contract";
import type { Query, QueryArg } from "telar/spec";
// fold-end
export function proveClosedOf(query: Query<{ readonly closed: number }, { readonly protocol: QueryArg<string> }>): void {
  const db = new DatabaseSync(":memory:");
  db.exec(`CREATE TABLE facts (case_id TEXT, kind TEXT, payload TEXT);
           INSERT INTO facts VALUES ('c-000001', 'case-opened', '{"protocol":"request"}'), ('c-000001', 'case-closed', '{}');`);
  assert.deepEqual(checkQuery(query, {
    select: (sql, params) => db.prepare(sql).all(params),
    args: { protocol: "request" }, rows: [{ closed: 1 }],
    invalidArgs: [{ args: { protocol: "" }, path: ["protocol"] }],
  }), []);
}
```

<a id="2-register-the-query-and-prove-it-on-a-scenario-trail"></a>
## 3. Register the query and prove it on a scenario trail

Register your queries alongside std's [`cases`](../reference/queries.md#cases) and [`caseStory`](../reference/queries.md#casestory) in [`defineInstallation({ queries })`](../reference/spec-core.md#defineinstallation), and return a [`TrailProof`](../reference/spec-types.md#trailproof) from `test` to prove the SQL on a [scenario](../learn/05-versions-and-queries.md#scenario) trail. To prove a refusal bites, return a mutant `{ scenario, failsWith: "<text>" }` alongside it ([`telar explore`](../reference/cli.md#telar-explore) skips mutants).

```ts
// fold-start
import { scenario } from "telar/scenario";
import { answer, contract, defineClass, defineInstallation, installation, protocol, role, step, t, type NoQueryArgs, type Query, type QueryArg } from "telar/spec";
import { cases, caseStory } from "telar/std";
const reviewer = role("reviewer", { view: "all" });
const review = defineClass("review", { authorized: [reviewer] });
const decision = contract("decision", { approved: t.boolean(), note: t.string({ nonEmpty: true }) });
const request = protocol("request", {
  data: { title: t.string({ nonEmpty: true }) }, states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("decide", { from: "open", to: "done", needs: [answer(reviewer, decision)] })],
});
// fold-end
export function wireDemo(
  closedByProtocol: Query<{ readonly protocol: string; readonly closed: number }, NoQueryArgs>,
  closedOf: Query<{ readonly closed: number }, { readonly protocol: QueryArg<string> }>,
) {
  return defineInstallation({
    name: "demo", queries: [closedByProtocol, closedOf, cases, caseStory],
    spec: ({ name }) => installation({ name, roles: [reviewer], classes: [review], root: request, protocols: [request], roster: { seating: {}, caps: {}, grants: {} } }),
    test: (_cfg, spec) => [{
      scenario: scenario({ id: "demo/request-closed", title: "closes one request", stories: ["story-1"], spec, world: { clockStart: "2026-01-01T00:00:00Z" } })
        .open("$r", { protocol: request, data: { title: "Ship v1" } })
        .bindSeat("$rev", { binding: "case", role: reviewer, case: "$r" })
        .answer({ case: "$r", seat: "$rev", payload: { approved: true, note: "Ready" } }).build(),
      proofs: [
        { query: closedByProtocol, rows: [{ protocol: "request", closed: 1 }] },
        { query: closedOf, args: { protocol: "request" }, rows: [{ closed: 1 }] },
      ],
    }],
  });
}
```

<a id="4-run-the-proof-and-query-a-live-trail"></a>
## Complete result

Save `installation.ts` with the exported queries, [`TrailProof`](../reference/spec-types.md#trailproof) scenario, and plugin entry points (`declare` and `call`):

```ts
// fold-start
import { scenario } from "telar/scenario";
import { answer, contract, defineClass, defineInstallation, defineQuery, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
import { cases, caseStory } from "telar/std";
const schema = <T>(validate: StandardSchema<T>["~standard"]["validate"]): StandardSchema<T> => ({ "~standard": { version: 1, vendor: "demo", validate } });
const nonEmpty = schema<string>((raw) => (typeof raw === "string" && raw.length > 0 ? { value: raw } : { issues: [{ message: "must be non-empty" }] }));
const closedByProtocolRow = schema<{ readonly protocol: string; readonly closed: number }>((raw) => {
  if (typeof raw !== "object" || raw === null) return { issues: [{ message: "row must be an object" }] };
  const [p, closed] = [Reflect.get(raw, "protocol"), Reflect.get(raw, "closed")];
  if (typeof p !== "string" || p.length === 0) return { issues: [{ path: ["protocol"], message: "must be non-empty" }] };
  return typeof closed === "number" && Number.isFinite(closed) ? { value: { protocol: p, closed } } : { issues: [{ path: ["closed"], message: "must be a number" }] };
});
const closedCountRow = schema<{ readonly closed: number }>((raw) => {
  const closed: unknown = typeof raw === "object" && raw !== null ? Reflect.get(raw, "closed") : undefined;
  return typeof closed === "number" && Number.isFinite(closed) ? { value: { closed } } : { issues: [{ path: ["closed"], message: "must be a number" }] };
});
const reviewer = role("reviewer", { view: "all" });
const review = defineClass("review", { authorized: [reviewer] });
const decision = contract("decision", { approved: t.boolean(), note: t.string({ nonEmpty: true }) });
const request = protocol("request", {
  data: { title: t.string({ nonEmpty: true }) }, states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("decide", { from: "open", to: "done", needs: [answer(reviewer, decision)] })],
});
// fold-end
export const closedByProtocol = defineQuery({
  name: "closed-by-protocol", row: closedByProtocolRow,
  sql: "SELECT json_extract(o.payload, '$.protocol') AS protocol, COUNT(*) AS closed FROM facts c JOIN facts o ON o.case_id = c.case_id AND o.kind = 'case-opened' WHERE c.kind = 'case-closed' GROUP BY protocol ORDER BY protocol",
});
export const closedOf = defineQuery({
  name: "closed-of", row: closedCountRow,
  args: { protocol: { schema: nonEmpty, description: "a protocol name, such as request" } },
  sql: "SELECT COUNT(*) AS closed FROM facts c JOIN facts o ON o.case_id = c.case_id AND o.kind = 'case-opened' WHERE c.kind = 'case-closed' AND json_extract(o.payload, '$.protocol') = :protocol",
});
export const demo = defineInstallation({
  name: "demo", queries: [closedByProtocol, closedOf, cases, caseStory],
  spec: ({ name }) => installation({ name, roles: [reviewer], classes: [review], root: request, protocols: [request], roster: { seating: {}, caps: {}, grants: {} } }),
  test: (_cfg, spec) => [{
    scenario: scenario({ id: "demo/request-closed", title: "closes one request", stories: ["story-1"], spec, world: { clockStart: "2026-01-01T00:00:00Z" } })
      .open("$r", { protocol: request, data: { title: "Ship v1" } })
      .bindSeat("$rev", { binding: "case", role: reviewer, case: "$r" })
      .answer({ case: "$r", seat: "$rev", payload: { approved: true, note: "Ready" } }).build(),
    proofs: [{ query: closedByProtocol, rows: [{ protocol: "request", closed: 1 }] }, { query: closedOf, args: { protocol: "request" }, rows: [{ closed: 1 }] }],
  }],
});
export const { declare, call } = demo;
```

Initialize `telar.config.ts`, keep manual seating for `reviewer` with one initial `request`, run [`telar test`](../reference/cli.md#telar-test), open and close the live case with [`telar host`](../reference/cli.md#telar-host) and [`telar answer`](../reference/cli.md#telar-answer), query the trail with [`telar query`](../reference/cli.md#telar-query), and run `query.test.ts`. See [Refusal codes](../reference/queries.md#refusal-codes) for query refusal codes.

```sh
telar init ./installation.ts
cat <<'EOF' > telar.config.ts
import { "demo" as installation } from "./installation.ts";
export default {
  ...installation.config({ name: "demo", seating: { roles: { reviewer: { manual: true } } } }),
  initialCases: [{ kind: "open", protocol: "request", data: { title: "Ship v1" } }],
};
EOF
telar test
telar host --once
printf '{"approved":true,"note":"Ready"}' | telar answer c-000001 - --seat s-000001
telar query closed-by-protocol
telar query closed-of request
node --input-type=module -e 'import { closedOf } from "./installation.ts"; import { proveClosedOf } from "./query.test.ts"; proveClosedOf(closedOf);'
```

`telar query closed-by-protocol` prints one JSON document:

```json
{"query":"closed-by-protocol","rows":[{"closed":1,"protocol":"request"}]}
```

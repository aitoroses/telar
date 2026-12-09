<a id="how-to-declare-and-test-a-query"></a>
# Declare and test a query

Declare a read-only [view](../learn/05-versions-and-queries.md#query) over the [trail](../learn/01-why-telar.md#trail), prove its SQL with [`checkView`](../reference/contract.md#checkview) and [`telar test`](../reference/cli.md#telar-test), and run it with [`telar query`](../reference/cli.md#telar-query).

## What it assumes

- [01. Why telar](../learn/01-why-telar.md) — installations, trails, cases, and protocols.
- [05. Versions and queries](../learn/05-versions-and-queries.md#query) — queries and scenarios.
- [Build an installation](../quickstart/build-an-installation.md#4-build-a-release-bundle) — the `telar` SDK alias installed and Node 22.18+ (or 24+) to run TypeScript contract proofs.

<a id="1-define-the-row-schema-and-sql"></a>
## 1. Define the row schema, roles, and SQL

Declare each view with [`defineView`](../reference/queries.md#defineview), supplying synchronous [`StandardSchema`](../reference/spec-wire-types.md#standardschema) v1 validators for `row` and any `args` bound in SQL as `:<name>`, plus `columns` roles and default `show` columns ([Declaring installation views](../reference/queries.md#declaring-installation-views), [The read model](../reference/queries.md#the-read-model), [Trail](../reference/trail.md)).

```ts
import { defineView, guide, type StandardSchema } from "telar/spec";

const schema = <T>(validate: StandardSchema<T>["~standard"]["validate"]): StandardSchema<T> => ({ "~standard": { version: 1, vendor: "demo", validate } });
const nonEmpty = schema<string>((raw) => (typeof raw === "string" && raw.length > 0 ? { value: raw } : { issues: [{ message: "must be non-empty" }] }));
const closedByProtocolRow = schema<{ readonly protocol: string; readonly closed: number }>((raw) => {
  if (typeof raw !== "object" || raw === null) return { issues: [{ message: "row must be an object" }] };
  const [protocol, closed] = [Reflect.get(raw, "protocol"), Reflect.get(raw, "closed")];
  if (typeof protocol !== "string" || protocol.length === 0) return { issues: [{ path: ["protocol"], message: "must be non-empty" }] };
  if (typeof closed !== "number" || !Number.isFinite(closed)) return { issues: [{ path: ["closed"], message: "must be a number" }] };
  return { value: { protocol, closed } };
});

export const closedByProtocol = defineView({
  name: "closed-by-protocol",
  summary: "Closed case count by protocol",
  sql: `SELECT json_extract(o.payload, '$.protocol') AS protocol, COUNT(*) AS closed
        FROM facts c JOIN facts o ON o.case_id = c.case_id AND o.kind = 'case-opened'
        WHERE c.kind = 'case-closed' GROUP BY protocol ORDER BY protocol`,
  row: closedByProtocolRow,
  columns: { protocol: "id", closed: "count" },
  show: ["protocol", "closed"],
  examples: ["telar query closed-by-protocol"],
});
export const closedOf = defineView({
  name: "closed-of",
  summary: "Closed case count for one protocol",
  args: { protocol: { schema: nonEmpty, description: "a protocol name, such as request" } },
  sql: `SELECT :protocol AS protocol, COUNT(*) AS closed
        FROM facts c JOIN facts o ON o.case_id = c.case_id AND o.kind = 'case-opened'
        WHERE c.kind = 'case-closed' AND json_extract(o.payload, '$.protocol') = :protocol`,
  row: closedByProtocolRow,
  columns: { protocol: "id", closed: "count" },
  show: ["protocol", "closed"],
  empty: guide`no closed cases for ${"protocol"} yet`,
  examples: ["telar query closed-of request"],
});
```

<a id="3-check-the-querys-contract-in-a-unit-test"></a><a id="2-prove-the-query-contract-in-a-unit-test"></a>
## 2. Prove the view contract in a unit test

Save a Node test module (`query.test.ts`), separate from the QuickJS installation module, and run [`checkView`](../reference/contract.md#checkview) against an in-memory `node:sqlite` database ([The contract](../reference/queries.md#the-contract)).

```ts
// fold-start
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { checkView } from "telar/contract";
import type { View, ViewArg } from "telar/spec";
// fold-end
export function proveClosedOf(view: View<{ readonly protocol: string; readonly closed: number }, { readonly protocol: ViewArg<string> }>): void {
  const db = new DatabaseSync(":memory:");
  db.exec(`CREATE TABLE facts (case_id TEXT, kind TEXT, payload TEXT);
           INSERT INTO facts VALUES ('c-000001', 'case-opened', '{"protocol":"request"}'), ('c-000001', 'case-closed', '{}');`);
  assert.deepEqual(checkView(view, {
    select: (sql, params) => db.prepare(sql).all(params),
    args: { protocol: "request" }, rows: [{ protocol: "request", closed: 1 }],
    invalidArgs: [{ args: { protocol: "" }, path: ["protocol"] }],
  }), []);
}
```

<a id="2-register-the-query-and-prove-it-on-a-scenario-trail"></a><a id="3-register-the-query-and-prove-it-on-a-scenario-trail"></a>
## 3. Register the view and prove it on a scenario trail

Register your views in [`defineInstallation({ views })`](../reference/spec-core.md#defineinstallation), and return a [`TrailProof`](../reference/spec-types.md#trailproof) from `test` to prove the SQL on a [scenario](../learn/05-versions-and-queries.md#scenario) trail. To prove a refusal bites, return a mutant `{ scenario, failsWith: "<text>" }` alongside it ([`telar explore`](../reference/cli.md#telar-explore) skips mutants).

```ts
// fold-start
import { scenario } from "telar/scenario";
import { answer, contract, defineClass, defineInstallation, installation, protocol, role, step, t, type NoViewArgs, type View, type ViewArg } from "telar/spec";
const reviewer = role("reviewer", { view: "all" });
const review = defineClass("review", { authorized: [reviewer] });
const decision = contract("decision", { approved: t.boolean(), note: t.string({ nonEmpty: true }) });
const request = protocol("request", {
  data: { title: t.string({ nonEmpty: true }) }, states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("decide", { from: "open", to: "done", needs: [answer(reviewer, decision)] })],
});
// fold-end
export function wireDemo(
  closedByProtocol: View<{ readonly protocol: string; readonly closed: number }, NoViewArgs>,
  closedOf: View<{ readonly protocol: string; readonly closed: number }, { readonly protocol: ViewArg<string> }>,
) {
  return defineInstallation({
    name: "demo", views: [closedByProtocol, closedOf],
    spec: ({ name }) => installation({ name, roles: [reviewer], classes: [review], root: request, protocols: [request], roster: { seating: {}, caps: {}, grants: {} } }),
    test: (_cfg, spec) => [{
      scenario: scenario({ id: "demo/request-closed", title: "closes one request", stories: ["story-1"], spec, world: { clockStart: "2026-01-01T00:00:00Z" } })
        .open("$r", { protocol: request, data: { title: "Ship v1" } })
        .bindSeat("$rev", { binding: "case", role: reviewer, case: "$r" })
        .answer({ case: "$r", seat: "$rev", payload: { approved: true, note: "Ready" } }).build(),
      proofs: [
        { view: closedByProtocol, rows: [{ protocol: "request", closed: 1 }] },
        { view: closedOf, args: { protocol: "request" }, rows: [{ protocol: "request", closed: 1 }] },
      ],
    }],
  });
}
```

<a id="4-run-the-proof-and-query-a-live-trail"></a>
## Complete result

Save `installation.ts` with the exported views, [`TrailProof`](../reference/spec-types.md#trailproof) scenario, and plugin entry points (`declare` and `call`):

```ts
// fold-start
import { scenario } from "telar/scenario";
import { answer, contract, defineClass, defineInstallation, defineView, guide, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
const schema = <T>(validate: StandardSchema<T>["~standard"]["validate"]): StandardSchema<T> => ({ "~standard": { version: 1, vendor: "demo", validate } });
const nonEmpty = schema<string>((raw) => (typeof raw === "string" && raw.length > 0 ? { value: raw } : { issues: [{ message: "must be non-empty" }] }));
const closedByProtocolRow = schema<{ readonly protocol: string; readonly closed: number }>((raw) => {
  if (typeof raw !== "object" || raw === null) return { issues: [{ message: "row must be an object" }] };
  const [p, closed] = [Reflect.get(raw, "protocol"), Reflect.get(raw, "closed")];
  if (typeof p !== "string" || p.length === 0) return { issues: [{ path: ["protocol"], message: "must be non-empty" }] };
  return typeof closed === "number" && Number.isFinite(closed) ? { value: { protocol: p, closed } } : { issues: [{ path: ["closed"], message: "must be a number" }] };
});
const reviewer = role("reviewer", { view: "all" });
const review = defineClass("review", { authorized: [reviewer] });
const decision = contract("decision", { approved: t.boolean(), note: t.string({ nonEmpty: true }) });
const request = protocol("request", {
  data: { title: t.string({ nonEmpty: true }) }, states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("decide", { from: "open", to: "done", needs: [answer(reviewer, decision)] })],
});
// fold-end
export const closedByProtocol = defineView({
  name: "closed-by-protocol", summary: "Closed case count by protocol", row: closedByProtocolRow,
  sql: "SELECT json_extract(o.payload, '$.protocol') AS protocol, COUNT(*) AS closed FROM facts c JOIN facts o ON o.case_id = c.case_id AND o.kind = 'case-opened' WHERE c.kind = 'case-closed' GROUP BY protocol ORDER BY protocol",
  columns: { protocol: "id", closed: "count" }, show: ["protocol", "closed"],
  examples: ["telar query closed-by-protocol"],
});
export const closedOf = defineView({
  name: "closed-of", summary: "Closed case count for one protocol", row: closedByProtocolRow,
  args: { protocol: { schema: nonEmpty, description: "a protocol name, such as request" } },
  sql: "SELECT :protocol AS protocol, COUNT(*) AS closed FROM facts c JOIN facts o ON o.case_id = c.case_id AND o.kind = 'case-opened' WHERE c.kind = 'case-closed' AND json_extract(o.payload, '$.protocol') = :protocol",
  columns: { protocol: "id", closed: "count" }, show: ["protocol", "closed"],
  empty: guide`no closed cases for ${"protocol"} yet`, examples: ["telar query closed-of request"],
});
export const demo = defineInstallation({
  name: "demo", views: [closedByProtocol, closedOf],
  spec: ({ name }) => installation({ name, roles: [reviewer], classes: [review], root: request, protocols: [request], roster: { seating: {}, caps: {}, grants: {} } }),
  test: (_cfg, spec) => [{
    scenario: scenario({ id: "demo/request-closed", title: "closes one request", stories: ["story-1"], spec, world: { clockStart: "2026-01-01T00:00:00Z" } })
      .open("$r", { protocol: request, data: { title: "Ship v1" } })
      .bindSeat("$rev", { binding: "case", role: reviewer, case: "$r" })
      .answer({ case: "$r", seat: "$rev", payload: { approved: true, note: "Ready" } }).build(),
    proofs: [{ view: closedByProtocol, rows: [{ protocol: "request", closed: 1 }] }, { view: closedOf, args: { protocol: "request" }, rows: [{ protocol: "request", closed: 1 }] }],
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
telar query
telar query closed-by-protocol
telar query closed-of request --json
node --input-type=module -e 'import { closedOf } from "./installation.ts"; import { proveClosedOf } from "./query.test.ts"; proveClosedOf(closedOf);'
```

`telar query closed-by-protocol --json` prints one `telar.view/1` document:

```json
{"format":"telar.view/1","view":"closed-by-protocol","args":{},"count":1,"total":1,"limit":50,"columns":{"closed":"count","protocol":"id"},"show":["protocol","closed"],"rows":[{"closed":1,"protocol":"request"}],"next":[],"skipped":[]}
```

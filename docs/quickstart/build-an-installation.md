# Build an installation

Author a minimal [installation](../learn/01-why-telar.md#installation) with one [protocol](../learn/01-why-telar.md#protocol) on `telar/spec` and one scenario on `telar/scenario`, verify it with [`telar check`](../reference/cli.md#telar-check) and [`telar test`](../reference/cli.md#telar-test), and build a distributable bundle.

## 1. Write `installation.ts`

Create `installation.ts` with one [role](../learn/02-protocols-and-needs.md#role), one [class](../learn/02-protocols-and-needs.md#class), one [contract](../learn/02-protocols-and-needs.md#contract), one [protocol](../learn/01-why-telar.md#protocol) with a single [step](../learn/01-why-telar.md#step), and a scenario used in both `pack` and `test`.

```ts
import { scenario } from "telar/scenario";
import {
  answer,
  contract,
  defineClass,
  defineInstallation,
  engine,
  fields,
  fromAnswer,
  installation,
  protocol,
  role,
  set,
  step,
  t,
  type TelarSpecV1,
} from "telar/spec";

const reviewer = role("reviewer", { view: "all" });
const ops = defineClass("ops", { authorized: [reviewer] });
const decision = contract("decision", {
  approved: t.boolean(),
  note: t.string({ nonEmpty: true }),
});
const requestData = fields({
  title: t.string({ nonEmpty: true }),
  note: engine(t.optional(t.string({ nonEmpty: true }))),
});
const request = protocol("request", {
  data: requestData,
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("decide", {
      from: "open",
      to: "done",
      needs: [answer(reviewer, decision)],
      then: [set(requestData.note, fromAnswer("note"))],
    }),
  ],
});

const requestDecided = (spec: TelarSpecV1) =>
  scenario({
    id: "demo/request-decided",
    title: "reviewer decides a request",
    stories: ["story-1"],
    spec,
    world: { clockStart: "2026-01-01T00:00:00Z" },
  })
    .open("$r", { protocol: request, data: { title: "Ship v1" } })
    .bindSeat("$rev", { binding: "case", role: reviewer, case: "$r" })
    .answer(
      { case: "$r", seat: "$rev", payload: { approved: true, note: "Ready" } },
      {
        expect: {
          states: { $r: "done" },
          phases: { $r: "closed" },
          data: { $r: { note: "Ready" } },
        },
      },
    )
    .build();

export const demo = defineInstallation({
  name: "demo",
  spec: ({ name }) =>
    installation({
      name,
      roles: [reviewer],
      classes: [ops],
      root: request,
      protocols: [request],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => [requestDecided(spec)],
  test: (_cfg, spec) => [{ scenario: requestDecided(spec) }],
});

export const { declare, call } = demo;
```

## 2. Initialize and check locally

Generate `telar.config.ts`, `telar.lock` ([The lock](../reference/lock.md)), and `tsconfig.json`, then verify the spec and `pack` scenarios.

```sh
telar init ./installation.ts
telar check
```

```text
CHECKED demo (1 scenarios, replay ok, cases <sha256>)
```

## 3. Run the scenario test suite

Run every scenario returned by `test` concurrently, each with unconditional [trail](../learn/01-why-telar.md#trail) replay.

```sh
telar test
```

## 4. Build a release bundle

Write `installation.d.mts` declaring the exported configuration surface. It must import only `telar/spec`, `telar/std`, or `telar/scenario`.

```ts
import type { Seating } from "telar/spec";

export declare const demo: {
  config(config: { readonly name: string; readonly seating?: Seating }): {
    readonly name: string;
    readonly seating?: Seating;
  };
};
```

Install the SDK under the `telar` package name matching your `telar` binary version along with `rolldown`, bundle the module with [`telar-module`](../reference/cli.md#telar-module), and pack `dist/demo.telar.json` with [`telar build`](../reference/cli.md#telar-build).

```sh
TELAR_VERSION="$(telar --version | awk '{print $2}')"
pnpm add -D "telar@npm:@aitoroses/telar@${TELAR_VERSION}" rolldown
pnpm exec telar-module installation.ts --out installation.mjs
telar build installation.mjs installation.d.mts --out dist
```

```text
BUILT dist/demo.telar.json
```

[`telar build`](../reference/cli.md#telar-build) verifies the SDK stamp on `installation.mjs`, checks that both files import only `telar/spec`, `telar/std`, and `telar/scenario`, type-checks `installation.d.mts`, and writes `dist/demo.telar.json`.

## Complete result

With `installation.ts` from step 1 and `installation.d.mts` from step 4 saved in your directory, run the full author loop:

```sh
telar init ./installation.ts
telar check
telar test
TELAR_VERSION="$(telar --version | awk '{print $2}')"
pnpm add -D "telar@npm:@aitoroses/telar@${TELAR_VERSION}" rolldown
pnpm exec telar-module installation.ts --out installation.mjs
telar build installation.mjs installation.d.mts --out dist
```

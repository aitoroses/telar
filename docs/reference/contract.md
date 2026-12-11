# Contract checks

The `telar/contract` entry point provides contract test harnesses for every world seam an [installation](../learn/01-why-telar.md#installation) implements: sources, observers, seat runners, evaluators, queries, and actions. Each checker returns an array of [`ContractViolation`](#contractviolation) items; an empty array means the subject satisfies what `telar` relies on.

## Functions

### `checkSource`

```ts
import { checkSource, type ContractViolation, type SourceFixture } from "telar/contract";
import type { AnySource } from "telar/spec";

checkSource satisfies (source: AnySource, fixture: SourceFixture) => ContractViolation[];
```

Walks `fixture.clock` as `telar host` does, feeding each poll's newest event back as `last`, and checks `source` against the source contract.

- **Parameters**: `source` — declared source to test; `fixture` — [`SourceFixture`](#sourcefixture) supplying options, clock timestamps, expected event count, and optional powers.
- **Returns**: `ContractViolation[]` (empty on pass).
- **Rules checked**: `id` (`<installation>/source/<name>/<v>`), `options` (accepts `fixture.options` and refuses each entry in `invalidOptions` at its expected path), `pure` (two polls at the same timestamp with the same input match), `event` (no invalid events), `once` (no repeated event keys), and `fires` (total unique events equal `fixture.events`).

See [Sources](sources.md), [Installation](../learn/01-why-telar.md#installation), and [Case](../learn/01-why-telar.md#case).

### `checkObserver`

```ts
import { checkObserver, type ContractViolation, type ObserverFixture } from "telar/contract";
import type { AnyObserver } from "telar/spec";

checkObserver satisfies (observer: AnyObserver, fixture: ObserverFixture) => ContractViolation[];
```

Checks `observer` across every case in `fixture.cases` and verifies grant enforcement on the first case that supplies `powers`.

- **Parameters**: `observer` — declared observer to test; `fixture` — [`ObserverFixture`](#observerfixture) supplying params and observation cases.
- **Returns**: `ContractViolation[]` (empty on pass).
- **Rules checked**: `id` (`<namespace>/observe/<name>/<v>`), `params` (accepts `fixture.params` and refuses `invalidParams` at expected paths), `answer` (`ok` matches each case), `evidence` (`ok: null` carries no evidence and non-null evidence passes `evidenceProblems`), `pure` (repeat observation returns identical JSON), and `grant` (ungranted powers fail with `GRANT_REFUSED`).

See [Observers](observers.md) and [Check](../learn/02-protocols-and-needs.md#check).

### `checkRunner`

```ts
import {
  checkRunner,
  type ContractViolation,
  type RunnerFixture,
  type RunnerSubject,
} from "telar/contract";

checkRunner satisfies <Options>(
  runner: RunnerSubject<Options>,
  fixture: RunnerFixture<Options>,
) => ContractViolation[];
```

Exercises a seat runner through option admission, `wake`, two `poll` calls, resume `wake` with the same `ref`, end `poll`, two `end` calls (accepting clean `void` return or [`RunnerError`](runners.md#runnererror) with [`RUNNER_ALREADY_ENDED`](runners.md#runner_already_ended)), and ungranted `wake`.

- **Parameters**: `runner` — [`RunnerSubject`](#runnersubject) implementing `admitOptions`, `wake`, `poll`, and `end`; `fixture` — [`RunnerFixture`](#runnerfixture) supplying options, seat, powers, and phase hooks.
- **Returns**: `ContractViolation[]` (empty on pass).
- **Errors**: only `end` and the ungranted `wake` probe catch thrown errors into [`ContractViolation`](#contractviolation) entries; exceptions thrown by the initial `wake`, `poll`, or resume `wake` calls propagate uncaught instead of returning a [`ContractViolation`](#contractviolation).
- **Rules checked**: `id` (valid runner id), `options` (admits `fixture.options` and refuses `invalidOptions`), `report` (allowed keys, non-empty `ref`, valid `state`), `holder` (non-empty strings, `ref` reserved), `identity` (`{ env, value }` shape), `work` (unique work ids matching `expectedWork` default `1`, valid `WorkEvidence`), `resume` (keeps `ref`), `end` (reaches `"ended"` when `onPhase` is set and returns cleanly or throws [`RunnerError`](runners.md#runnererror) with code [`RUNNER_ALREADY_ENDED`](runners.md#runner_already_ended) on both `end` calls), and `grant` (ungranted `wake` throws `GRANT_REFUSED`).

See [Seat runners](runners.md) and [Seat](../learn/03-roles-seats-and-views.md#seat).

### `checkEvaluator`

```ts
import { checkEvaluator, type ContractViolation, type EvaluatorFixture } from "telar/contract";
import type { AnyEvaluator } from "telar/spec";

checkEvaluator satisfies (evaluator: AnyEvaluator, fixture: EvaluatorFixture) => ContractViolation[];
```

Evaluates every case in `fixture.cases` twice and checks determinism, output decoding, and coverage of both `true` and `false` outcomes.

- **Parameters**: `evaluator` — declared evaluator to test; `fixture` — [`EvaluatorFixture`](#evaluatorfixture) supplying input cases and expected `holds` booleans.
- **Returns**: `ContractViolation[]` (empty on pass).
- **Rules checked**: `id` (`<installation>/evaluator/<name>/<v>`), `shape` (`decodeEvaluation` succeeds), `pure` (repeat evaluation matches), and `decides` (each case matches `holds` and the fixture reaches both `true` and `false`).

See [Evaluators](evaluators.md) and [Check](../learn/02-protocols-and-needs.md#check).

### `checkView`

```ts
import { checkView, type ContractViolation, type ViewFixture } from "telar/contract";
import type { View, ViewArgs } from "telar/spec";

checkView satisfies <Row, A extends ViewArgs>(
  typed: View<Row, A>,
  typedFixture: ViewFixture<A>,
) => ContractViolation[];
```

Validates a declared view's §16.1 admission, argument binding, SQL parameter parity via `EXPLAIN`, row decoding, column role coverage, and determinism.

- **Parameters**: `typed` — declared `View` to test; `typedFixture` — [`ViewFixture`](#viewfixture) supplying `select`, valid `args`, expected non-empty `rows`, and optional `invalidArgs`.
- **Returns**: `ContractViolation[]` (empty on pass).
- **Rules checked**: `name` (matches `/^[a-z][a-z0-9-]*$/`), `admit` (every §16.1 admission rule via `admitView`), `args` (binds `fixture.args`, refuses `invalidArgs`, extra arguments, and each omitted declared argument at the expected path), `params` (SQL `Variable` count equals declared argument count), `rows` (fixture expects at least one row, every row key has a column role, and decoded rows match canonically), and `pure` (repeat query returns identical canonical rows).

See [Queries and views](queries.md) and [Trail](../learn/01-why-telar.md#trail).

### `checkQuery`

```ts
import { checkQuery, type ContractViolation, type QueryFixture } from "telar/contract";
import type { Query, QueryArgs } from "telar/spec";

checkQuery satisfies <Row, A extends QueryArgs>(
  typed: Query<Row, A>,
  typedFixture: QueryFixture<A>,
) => ContractViolation[];
```

Deprecated (use [`checkView`](#checkview)). Validates a declared legacy query's name, argument binding, SQL parameter parity via `EXPLAIN`, row decoding, and determinism.

- **Parameters**: `typed` — declared `Query` to test; `typedFixture` — [`QueryFixture`](#queryfixture) supplying `select`, valid `args`, expected non-empty `rows`, and optional `invalidArgs`.
- **Returns**: `ContractViolation[]` (empty on pass).
- **Rules checked**: `name` (matches `/^[a-z][a-z0-9-]*$/`), `args` (binds `fixture.args`, refuses `invalidArgs`, extra arguments, and each omitted declared argument at the expected path), `params` (SQL `Variable` count equals declared argument count), `rows` (fixture expects at least one row and decoded rows match canonically), and `pure` (repeat query returns identical canonical rows).

See [Queries and views](queries.md) and [Trail](../learn/01-why-telar.md#trail).

### `checkAction`

```ts
import { checkAction, type ActionFixture, type ContractViolation } from "telar/contract";
import type { RunnableAction } from "telar/spec";

checkAction satisfies (action: RunnableAction, fixture: ActionFixture) => ContractViolation[];
```

Runs each case in `fixture.cases` twice and also probes `action.run` with ungranted powers.

- **Parameters**: `action` — `RunnableAction` to test; `fixture` — [`ActionFixture`](#actionfixture) supplying input cases, optional powers, and expected refusal codes.
- **Returns**: `ContractViolation[]` (empty on pass).
- **Rules checked**: `id` (`<namespace>/action/<name>/<v>`), `outcome` (no bare errors without an `UPPER_SNAKE` `code`, output round-trips through JSON, outcome matches expected `code` or success), `repeat` (second call produces the same outcome kind), and `grant` (touching ungranted process, files, network, or read powers ends in `GRANT_REFUSED`).

See [Actions](actions.md) and [Action](../learn/02-protocols-and-needs.md#action).

## Fixture and result types

### `ContractViolation`

```ts
import type { ContractViolation } from "telar/contract";

export const asViolation = (v: ContractViolation): {
  readonly rule: string;
  readonly message: string;
} => v;
```

One contract failure reported by any `check*` function in `telar/contract`. `rule` names the failed contract rule (such as `"id"`, `"pure"`, or `"grant"`); `message` describes the mismatch. See [Installation](../learn/01-why-telar.md#installation).

### `SourceFixture`

```ts
import type { SourceFixture } from "telar/contract";
import type { WorldPowers } from "telar/spec";

export const asSourceFixture = (f: SourceFixture): {
  readonly options: unknown;
  readonly invalidOptions?: readonly {
    readonly options: unknown;
    readonly path: readonly string[];
  }[];
  readonly clock: readonly string[];
  readonly events: number;
  readonly powers?: WorldPowers;
} => f;
```

Input fixture for [`checkSource`](#checksource). `clock` lists UTC timestamps walked in order, `events` is the exact number of unique event keys the walk must yield, `invalidOptions` lists option values with their expected refusal path, and `powers` supplies fake world powers (defaults to `hostWorldPowers()`). See [Case](../learn/01-why-telar.md#case).

### `ObserverCase`

```ts
import type { ObserverCase } from "telar/contract";
import type { WorldPowers } from "telar/spec";

export const asObserverCase = (c: ObserverCase): {
  readonly check: string;
  readonly args: Readonly<Record<string, unknown>>;
  readonly powers?: WorldPowers;
  readonly ok: boolean | null;
} => c;
```

One check observation inside [`ObserverFixture`](#observerfixture). Names the `check`, its `args`, optional fake `powers`, and expected `ok` verdict (`true`, `false`, or `null` for not yet decided). See [Check](../learn/02-protocols-and-needs.md#check).

### `ObserverFixture`

```ts
import type { ObserverCase, ObserverFixture } from "telar/contract";

export const asObserverFixture = (f: ObserverFixture): {
  readonly params: unknown;
  readonly invalidParams?: readonly {
    readonly params: unknown;
    readonly path: readonly string[];
  }[];
  readonly cases: readonly ObserverCase[];
} => f;
```

Input fixture for [`checkObserver`](#checkobserver). Supplies valid `params`, optional `invalidParams` with expected refusal paths, and the [`ObserverCase`](#observercase) list to run. See [Check](../learn/02-protocols-and-needs.md#check).

### `RunnerSubject`

```ts
import type { RunnerSubject } from "telar/contract";
import type {
  RunnerEndInput,
  RunnerOptionValidation,
  RunnerPollInput,
  RunnerReport,
  RunnerWakeInput,
  WorldPowers,
} from "telar/spec";

export const asRunnerSubject = <Options>(r: RunnerSubject<Options>): {
  readonly id: string;
  readonly admitOptions: (raw: unknown) => RunnerOptionValidation<unknown>;
  readonly wake: (input: RunnerWakeInput<Options>, powers: WorldPowers) => RunnerReport;
  readonly poll: (input: RunnerPollInput<Options>, powers: WorldPowers) => RunnerReport;
  readonly end: (input: RunnerEndInput<Options>, powers: WorldPowers) => void;
} => r;
```

Structural interface accepted by [`checkRunner`](#checkrunner). Any runner created with `defineRunner` satisfies it. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RunnerFixture`

```ts
import type { RunnerFixture } from "telar/contract";
import type { RunnerSeatRef, WorldPowers } from "telar/spec";

export const asRunnerFixture = <Options>(f: RunnerFixture<Options>): {
  readonly options: Options;
  readonly invalidOptions?: readonly {
    readonly options: unknown;
    readonly path: readonly string[];
  }[];
  readonly seat?: RunnerSeatRef;
  readonly powers?: WorldPowers;
  readonly onPhase?: (phase: "work" | "ended") => void;
  readonly expectedWork?: number;
} => f;
```

Input fixture for [`checkRunner`](#checkrunner). `seat` defaults to a case-bound `worker` seat, `onPhase` lets the fixture switch a fake world between `"work"` and `"ended"`, and `expectedWork` sets the expected count of unique reported work ids (default `1`). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `EvaluatorFixture`

```ts
import type { EvaluatorFixture } from "telar/contract";
import type { EvaluatorArgs } from "telar/spec";

export const asEvaluatorFixture = (f: EvaluatorFixture): {
  readonly cases: readonly { readonly args: EvaluatorArgs; readonly holds: boolean }[];
} => f;
```

Input fixture for [`checkEvaluator`](#checkevaluator). Each entry supplies `args` and expected `holds`; the list must reach both `true` and `false`. See [Check](../learn/02-protocols-and-needs.md#check).

### `ViewFixture`

```ts
import type { ViewFixture } from "telar/contract";
import type { ViewArgInput, ViewArgs, ViewParam } from "telar/spec";

export const asViewFixture = <A extends ViewArgs>(f: ViewFixture<A>): {
  readonly select: (sql: string, params: Readonly<Record<string, ViewParam>>) => readonly unknown[];
  readonly args: ViewArgInput<A>;
  readonly rows: readonly unknown[];
  readonly invalidArgs?: readonly {
    readonly args: Readonly<Record<string, string>>;
    readonly path: readonly string[];
  }[];
} => f;
```

Input fixture for [`checkView`](#checkview). `select` executes SQL (including `EXPLAIN <sql>`) on a trail, `args` supplies valid view arguments, `rows` lists at least one expected decoded row, and `invalidArgs` lists raw string maps with expected refusal paths. See [Trail](../learn/01-why-telar.md#trail).

### `QueryFixture`

```ts
import type { QueryFixture } from "telar/contract";
import type { QueryArgInput, QueryArgs, QueryParam } from "telar/spec";

export const asQueryFixture = <A extends QueryArgs>(f: QueryFixture<A>): {
  readonly select: (sql: string, params: Readonly<Record<string, QueryParam>>) => readonly unknown[];
  readonly args: QueryArgInput<A>;
  readonly rows: readonly unknown[];
  readonly invalidArgs?: readonly {
    readonly args: Readonly<Record<string, string>>;
    readonly path: readonly string[];
  }[];
} => f;
```

Deprecated (use [`ViewFixture`](#viewfixture)). Input fixture for [`checkQuery`](#checkquery). `select` executes SQL (including `EXPLAIN <sql>`) on a trail, `args` supplies valid query arguments, `rows` lists at least one expected decoded row, and `invalidArgs` lists raw string maps with expected refusal paths. See [Trail](../learn/01-why-telar.md#trail).

### `ActionCase`

```ts
import type { ActionCase } from "telar/contract";
import type { WorldPowers } from "telar/spec";

export const asActionCase = (c: ActionCase): {
  readonly input: Readonly<Record<string, unknown>>;
  readonly powers?: WorldPowers;
  readonly code?: string;
} => c;
```

One action invocation inside [`ActionFixture`](#actionfixture). Supplies `input`, optional fake `powers`, and the expected `UPPER_SNAKE` refusal `code` (omitted when the action must succeed). See [Action](../learn/02-protocols-and-needs.md#action).

### `ActionFixture`

```ts
import type { ActionCase, ActionFixture } from "telar/contract";

export const asActionFixture = (f: ActionFixture): {
  readonly cases: readonly ActionCase[];
} => f;
```

Input fixture for [`checkAction`](#checkaction), holding the list of [`ActionCase`](#actioncase) entries to execute. See [Action](../learn/02-protocols-and-needs.md#action).

# 04. World and powers

Protocols, [seats](03-roles-seats-and-views.md#seat), and [messages](03-roles-seats-and-views.md#message) describe what happens inside the [trail](01-why-telar.md#trail), yet real work depends on outside systems. CI status must be read, complex rules must be computed, external events must open [cases](01-why-telar.md#case), external tools must run seats, and side effects must clean up after themselves.

`telar` keeps the engine pure and pushes every outside interaction behind typed seams controlled by explicit grants.

## World

The **world** is everything outside `telar` that an [installation](01-why-telar.md#installation) acts on and reads ([ADR 0007](../adr/0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md)).

The core fixes the shape of each world seam. Every installation fills those seams with its own code and configuration, and the host records the resulting facts on the [trail](01-why-telar.md#trail).

## Powers and grants

An installation needs a clear record of what outside access its code uses, without hidden I/O scattered across plugins. `telar` models isolation as **trust plus grants** ([ADR 0013](../adr/0013-plugins-get-the-four-powers-only-through-grants.md)), not an OS sandbox: plugins run as trusted installation code, and every outside call passes through four core **powers** (`process`, `files`, `network`, and `clock`). Alongside those four, the engine provides one `read` power that inspects the [trail](01-why-telar.md#trail) through the caller's [view](03-roles-seats-and-views.md#view) ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md)).

In TypeScript, the WorldPowers object exposes `process`, `files`, `network`, `read`, and `roots` (named directories allowed for the caller). Wall-clock timestamps from `clock` arrive as inputs and results (`now`, `startedAt`, and `endedAt`) rather than as a callable method. Every power call requires both a declared capability on the installation and a matching grant in `roster.grants`. Any ungranted call fails with `GRANT_REFUSED`.

<details>
<summary>Aside: grant namespaces (<code>roster.grants</code>)</summary>

The host grants each piece under the namespace prefix of its identifier. An installation piece named `acme/observe/flag/1` runs under `roster.grants.acme`, while a standard piece named [`telar.std/observe/command/1`](../reference/observers.md#telarstdobservecommand1) runs under `roster.grants["telar.std"]`. A piece cannot choose or widen its own namespace.

</details>

## Observer

An **observer** fills an observed [check](02-protocols-and-needs.md#check) by reading the [world](#world) under grants ([ADR 0045](../adr/0045-an-observed-check-names-a-std-observer-and-the-host-reads-the-world-under-grants.md)).

Declare an observer with [`defineObserver`](../reference/observers.md#defineobserver); see [Observers](../reference/observers.md#contract) for the observation verdict shape, evidence fields, and standard observers.

## Evaluator

An **evaluator** fills a computed [check](02-protocols-and-needs.md#check) with a pure function over check arguments ([ADR 0028](../adr/0028-a-check-is-observed-from-the-world-or-computed-by-a-named-evaluator.md)).

Standard evaluators (`telar.std/compare/1`, `telar.std/ladder/1`) run in Rust and are re-verified on replay. Installation evaluators declared with [`defineEvaluator`](../reference/evaluators.md#defineevaluator) run in QuickJS with no powers. Replay trusts their recorded `check-observed` facts.

## Source

A **source** turns events in the [world](#world) into new [cases](01-why-telar.md#case) ([ADR 0047](../adr/0047-a-world-event-opens-a-case.md)).

Declare a source with [`defineSource`](../reference/sources.md#definesource). On each pass, the host calls `poll` with the current clock `now` and the `last` event recorded on the [trail](01-why-telar.md#trail), then records each new event key once as a `case-opened` fact.

## Runner

A **runner** executes a [seat](03-roles-seats-and-views.md#seat)'s work in an external runtime or tool ([ADR 0046](../adr/0046-seat-runners-are-world.md)).

Declare a runner with [`defineRunner`](../reference/runners.md#definerunner) with three operations: `wake` starts a session (without `ref`) or resumes an existing one (with `ref`), `poll` reports progress and completed work readings, and `end` tears down the external session idempotently. When a seat's cases end or a binding change displaces it, the host runs `end` before committing the seat's closure and retries `end` on the next pass if cleanup fails.

```ts
import {
  ObserverError,
  RunnerError,
  defineEvaluator,
  defineObserver,
  defineRunner,
  defineSource,
  type StandardSchema,
} from "telar/spec";

const nonEmpty: StandardSchema<string> = {
  "~standard": {
    version: 1,
    vendor: "acme",
    validate: (raw) =>
      typeof raw === "string" && raw.length > 0
        ? { value: raw }
        : { issues: [{ message: "must be non-empty" }] },
  },
};
const emptyObj: StandardSchema<Record<string, never>> = {
  "~standard": { version: 1, vendor: "acme", validate: () => ({ value: {} }) },
};

export const flagObserver = defineObserver({
  id: "acme/observe/flag/1",
  params: emptyObj,
  observe: ({ check }, powers) => {
    const out = powers.process({ executable: "flags", args: [check] });
    if (out.exitCode !== 0) {
      throw new ObserverError(
        "OBSERVER_COMMAND_FAILED",
        `flags exited ${String(out.exitCode)}: ${out.stderr.trim()}`,
      );
    }
    const state = out.stdout.trim();
    if (state === "pending") return { ok: null };
    if (state === "on" || state === "off") {
      return { ok: state === "on", evidence: { refs: [{ kind: "flag", id: check }] } };
    }
    throw new ObserverError("INVALID_OBSERVER_RESPONSE", `unexpected flag output: ${state}`);
  },
});

export const majorityEvaluator = defineEvaluator({
  id: "acme/evaluator/majority/1",
  evaluate: ({ votes }) => {
    const list = Array.isArray(votes) ? votes : [];
    const yes = list.filter((v) => v === true).length;
    return { holds: yes * 2 > list.length, evidence: `${yes} of ${list.length}` };
  },
});

export const inboxSource = defineSource({
  id: "acme/source/inbox/1",
  options: emptyObj,
  event: { title: nonEmpty },
  poll: ({ now, last }) =>
    last !== undefined ? [] : [{ key: "msg-1", at: now, data: { title: "Check release" } }],
});

export const workerRunner = defineRunner({
  id: "acme/runner/worker/1",
  options: emptyObj,
  wake: ({ seat, prompt, ref }, powers) => {
    const args = ref === undefined ? ["start", seat.seat] : ["resume", ref];
    const out = powers.process({ executable: "worker", args, stdin: prompt });
    if (out.exitCode !== 0) {
      throw new RunnerError(
        "RUNNER_ERROR",
        `worker wake exited ${String(out.exitCode)}: ${out.stderr.trim()}`,
      );
    }
    const sessionRef = ref ?? out.stdout.trim();
    if (sessionRef.length === 0) {
      throw new RunnerError("RUNNER_ERROR", "worker start returned no session ref");
    }
    return { ref: sessionRef, state: "idle" };
  },
  poll: ({ ref }) => ({ ref, state: "idle" }),
  end: ({ ref }, powers) => {
    const out = powers.process({ executable: "worker", args: ["end", ref] });
    if (out.exitCode !== 0) {
      throw new RunnerError(
        "RUNNER_ERROR",
        `worker end exited ${String(out.exitCode)}: ${out.stderr.trim()}`,
      );
    }
  },
});
```

## Revert

A **revert** undoes an [action](02-protocols-and-needs.md#action) because its [case](01-why-telar.md#case) was cancelled.

Mark an action `reversible` and name its compensating action with `revert` on [`defineAction`](../reference/actions.md#defineaction). Spec admission verifies that the named revert action exists in the installation.

## Release

A **release** cleans up after an [action](02-protocols-and-needs.md#action) when its [case](01-why-telar.md#case) ends, however it ends (closed or cancelled).

Name a cleanup action with `release` on [`defineAction`](../reference/actions.md#defineaction) to declare how temporary resources such as locks or staging branches are freed once the case finishes. Spec admission verifies that the named release action exists in the installation.

## What this unlocks

An installation can now sense and change the outside world under strict grants. Next, [05. Versions and queries](05-versions-and-queries.md) explains how a running installation lives on disk, evolves across versions without breaking open cases, answers read-only SQL queries, and proves its rules with scenarios.

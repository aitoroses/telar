# Write an observer

Wire std's [`commandObserver`](../reference/observers.md#telarstdobservecommand1), write a custom observer with [`defineObserver`](../reference/observers.md#an-installations-observers), prove it with [`checkObserver`](../reference/observers.md#the-contract-checkobserver), and test it in a scenario.

## What it assumes

- [01. Why telar](../learn/01-why-telar.md) — installations, trails, cases, protocols, and steps.
- [02. Protocols and needs](../learn/02-protocols-and-needs.md) — contracts, needs, checks, and refs.

## 1. Wire std's command observer

Bind [`telar.std/observe/command/1`](../reference/observers.md#telarstdobservecommand1) on an observed [check](../learn/02-protocols-and-needs.md#check), list [`commandObserver`](../reference/observers.md#telarstdobservecommand1) in the [installation](../learn/01-why-telar.md#installation), and grant the executable under `roster.grants["telar.std"]` ([Standard observers](../reference/observers.md#telarstdobservecommand1)).

```ts
// fold-start
import { check, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from "telar/spec";
import { commandObserver } from "telar/std";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const repoIn = contract("repo-in", { repo: t.string({ nonEmpty: true }) });
const shipData = fields({ repo: t.string({ nonEmpty: true }) });
// fold-end
const healthy = check("health.ok", {
  input: repoIn,
  observe: { observer: "telar.std/observe/command/1", params: { executable: "/usr/local/bin/health", args: [] } },
});
const ship = protocol("ship", {
  data: shipData, states: ["open", "live"], start: "open", final: ["live"],
  steps: [step("go", { from: "open", to: "live", needs: [healthy({ repo: shipData.repo })] })],
});
export const acme = defineInstallation({
  name: "acme", observers: [commandObserver], capabilities: ["process"],
  spec: ({ name }) => installation({
    name, roles: [lead], classes: [ops], root: ship, protocols: [ship],
    roster: { seating: {}, caps: {}, grants: { "telar.std": { process: [{ executable: "/usr/local/bin/health", args: [] }] } } },
  }),
});
```

`telar check` admits `observe.params`, and `telar host` records `check-observed` with its evidence on each pass ([Contract](../reference/observers.md#contract)).

## 2. Write a custom observer

Declare a Standard Schema for params and pass it to [`defineObserver`](../reference/observers.md#an-installations-observers). Return `{ ok: null }` for "not yet", throw [`ObserverError`](../reference/observers.md#an-installations-observers) on failure, and use [`parseIsoUtc`](../reference/sources.md#time-helpers) and [`formatIsoUtc`](../reference/sources.md#time-helpers) for timestamps in QuickJS.

```ts
import { defineObserver, ObserverError, type StandardSchema } from "telar/spec";

const flagParams: StandardSchema<{ readonly executable: string }> = {
  "~standard": {
    version: 1, vendor: "acme",
    validate: (raw) => {
      const executable: unknown = typeof raw === "object" && raw !== null ? Reflect.get(raw, "executable") : undefined;
      return typeof executable === "string" && executable.length > 0
        ? { value: { executable } }
        : { issues: [{ path: ["executable"], message: "executable must be a non-empty string" }] };
    },
  },
};

export const flag = defineObserver({
  id: "acme/observe/flag/1",
  params: flagParams,
  observe: ({ check, params }, powers) => {
    const out = powers.process({ executable: params.executable, args: [check] });
    if (out.exitCode !== 0) throw new ObserverError("FLAG_UNREADABLE", out.stderr.trim());
    const state = out.stdout.trim();
    return state === "pending" ? { ok: null } : { ok: state === "on", evidence: { refs: [{ kind: "flag", id: check }] } };
  },
});
```

List the observer in the installation and grant its executable under `roster.grants.acme`. For HTTP observers such as [`httpStatusObserver`](../reference/observers.md#telarstdobservehttp-status1), [`githubChecksObserver`](../reference/observers.md#telarstdobservegithub-checks1), and [`githubPullObserver`](../reference/observers.md#telarstdobservegithub-pull1), declare `capabilities: ["network"]` and grant each `(method, pathPrefixes)` entry under the observer's namespace ([Standard observers](../reference/observers.md#standard-observers)).

## 3. Prove it and test it in a scenario

Run [`checkObserver`](../reference/observers.md#the-contract-checkobserver) with valid params, `invalidParams`, and cases for `true`, `false`, and `null` ([The contract](../reference/observers.md#the-contract-checkobserver)), then supply `world.process` stubs in a scenario ([An installation's observers](../reference/observers.md#an-installations-observers)).

```ts
// fold-start
import assert from "node:assert/strict";
import { checkObserver } from "telar/contract";
import { scenario } from "telar/scenario";
import { fakeFiles, fakeRead, type AnyObserver, type TelarSpecV1, type WorldPowers } from "telar/spec";
const world = (stdout: string): WorldPowers => ({
  roots: {}, files: fakeFiles(), read: fakeRead(), network: () => { throw new Error("unused"); },
  process: () => ({ exitCode: 0, stdout, stderr: "", startedAt: "2026-01-01T00:00:00Z", endedAt: "2026-01-01T00:00:01Z" }),
});
// fold-end
export function proveFlag(observer: AnyObserver, spec: TelarSpecV1) {
  assert.deepEqual(checkObserver(observer, {
    params: { executable: "flags" }, invalidParams: [{ params: { executable: "" }, path: ["executable"] }],
    cases: [
      { check: "launch.flag", args: {}, powers: world("on"), ok: true },
      { check: "launch.flag", args: {}, powers: world("off"), ok: false },
      { check: "launch.flag", args: {}, powers: world("pending"), ok: null },
    ],
  }), []);
  return scenario({ id: "acme/launch", title: "the flag closes the launch", spec, world: { process: [{ executable: "flags", stdout: "on" }] } })
    .open("$l", { protocol: "launch", data: { env: "prod" } }, { expect: { states: { $l: "live" } } }).build();
}
```

## Complete result

```ts
// fold-start
import assert from "node:assert/strict";
import { checkObserver } from "telar/contract";
import { scenario } from "telar/scenario";
import { check, contract, defineClass, defineInstallation, defineObserver, fakeFiles, fakeRead, fields, installation, ObserverError, protocol, role, step, t, type StandardSchema, type WorldPowers } from "telar/spec";
const flagParams: StandardSchema<{ readonly executable: string }> = {
  "~standard": {
    version: 1, vendor: "acme",
    validate: (raw) => {
      const executable: unknown = typeof raw === "object" && raw !== null ? Reflect.get(raw, "executable") : undefined;
      return typeof executable === "string" && executable.length > 0 ? { value: { executable } } : { issues: [{ path: ["executable"], message: "required" }] };
    },
  },
};
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const launchIn = contract("launch-in", { env: t.string({ nonEmpty: true }) });
const launchData = fields({ env: t.string({ nonEmpty: true }) });
const world = (stdout: string): WorldPowers => ({
  roots: {}, files: fakeFiles(), read: fakeRead(), network: () => { throw new Error("unused"); },
  process: () => ({ exitCode: 0, stdout, stderr: "", startedAt: "2026-01-01T00:00:00Z", endedAt: "2026-01-01T00:00:01Z" }),
});
// fold-end
export const flag = defineObserver({
  id: "acme/observe/flag/1", params: flagParams,
  observe: ({ check: name, params }, powers) => {
    const out = powers.process({ executable: params.executable, args: [name] });
    if (out.exitCode !== 0) throw new ObserverError("FLAG_UNREADABLE", out.stderr.trim());
    const state = out.stdout.trim();
    return state === "pending" ? { ok: null } : { ok: state === "on", evidence: { refs: [{ kind: "flag", id: name }] } };
  },
});
const launchFlag = check("launch.flag", { input: launchIn, observe: { observer: flag.id, params: { executable: "flags" } } });
const launch = protocol("launch", {
  data: launchData, states: ["open", "live"], start: "open", final: ["live"],
  steps: [step("go", { from: "open", to: "live", needs: [launchFlag({ env: launchData.env })] })],
});
export const acme = defineInstallation({
  name: "acme", observers: [flag], capabilities: ["process"],
  spec: ({ name }) => installation({
    name, roles: [lead], classes: [ops], root: launch, protocols: [launch],
    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: "flags", argsPrefix: ["launch"] }] } } },
  }),
  pack: (_cfg, spec) => [
    scenario({ id: "acme/launch", title: "the flag closes the launch", spec, world: { process: [{ executable: "flags", stdout: "on" }] } })
      .open("$l", { protocol: launch, data: { env: "prod" } }, { expect: { states: { $l: "live" } } }).build(),
  ],
});
assert.deepEqual(checkObserver(flag, {
  params: { executable: "flags" }, invalidParams: [{ params: { executable: "" }, path: ["executable"] }],
  cases: [
    { check: "launch.flag", args: { env: "prod" }, powers: world("on"), ok: true },
    { check: "launch.flag", args: { env: "prod" }, powers: world("off"), ok: false },
    { check: "launch.flag", args: { env: "prod" }, powers: world("pending"), ok: null },
  ],
}), []);
```

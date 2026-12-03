<a id="how-to-write-an-observer"></a>
# Write an observer

Wire std's [`commandObserver`](../reference/observers.md#commandobserver), write a custom observer with [`defineObserver`](../reference/observers.md#defineobserver), prove it with [`checkObserver`](../reference/contract.md#checkobserver), and test it in a scenario.

## What it assumes

- [01. Why telar](../learn/01-why-telar.md) — installations, trails, cases, protocols, and steps.
- [02. Protocols and needs](../learn/02-protocols-and-needs.md) — contracts, needs, checks, and refs.
- [Build an installation](../quickstart/build-an-installation.md#4-build-a-release-bundle) — the `telar` SDK alias installed and Node 22.18+ (or 24+) to run TypeScript contract proofs.

<a id="1-read-stds-command-observer"></a><a id="2-run-it"></a>
## 1. Wire std's command observer

Bind [`telar.std/observe/command/1`](../reference/observers.md#telarstdobservecommand1) on an observed [check](../learn/02-protocols-and-needs.md#check), list [`commandObserver`](../reference/observers.md#commandobserver) in the [installation](../learn/01-why-telar.md#installation), and grant the executable under `roster.grants["telar.std"]` ([Contract](../reference/observers.md#contract), [Standard observers](../reference/observers.md#telarstdobservecommand1)).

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
export const { declare, call } = acme;
```

<a id="3-write-your-own"></a>
## 2. Write a custom observer

Declare a Standard Schema for params and pass it to [`defineObserver`](../reference/observers.md#defineobserver). Return `{ ok: null }` for "not yet", throw [`ObserverError`](../reference/observers.md#observererror) on failure, and use [`parseIsoUtc`](../reference/spec-core.md#parseisoutc) and [`formatIsoUtc`](../reference/spec-core.md#formatisoutc) for timestamps in QuickJS.

```ts
import { defineObserver, ObserverError, type StandardSchema } from "telar/spec";

const flagParams: StandardSchema<{ readonly executable: string }> = {
  "~standard": { version: 1, vendor: "acme", validate: (raw) => {
    const executable: unknown = typeof raw === "object" && raw !== null ? Reflect.get(raw, "executable") : undefined;
    return typeof executable === "string" && executable.length > 0 ? { value: { executable } } : { issues: [{ path: ["executable"], message: "required" }] };
  } },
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

List the observer in the installation and grant its executable under `roster.grants.acme` (process grants compare whole `argv` elements, so passing `launch.flag` as one argument requires granting `args: ["launch.flag"]`). For HTTP observers such as [`httpStatusObserver`](../reference/observers.md#httpstatusobserver), [`githubChecksObserver`](../reference/observers.md#githubchecksobserver), and [`githubPullObserver`](../reference/observers.md#githubpullobserver), declare `capabilities: ["network"]` and grant each `(method, pathPrefixes)` entry under the observer's namespace ([Standard observers](../reference/observers.md#standard-observers)).

<a id="4-prove-it"></a>
## 3. Prove it and test it in a scenario

Save a Node test module (`observer.test.ts`), separate from the QuickJS installation module, to run [`checkObserver`](../reference/contract.md#checkobserver) with valid params, `invalidParams`, and cases for `true`, `false`, and `null` ([The contract](../reference/observers.md#the-contract-checkobserver)), then supply `world.process` stubs in a `pack` scenario ([An installation's observers](../reference/observers.md#an-installations-observers)).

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
export function proveFlag(observer: AnyObserver): void {
  assert.deepEqual(checkObserver(observer, {
    params: { executable: "flags" }, invalidParams: [{ params: { executable: "" }, path: ["executable"] }],
    cases: [
      { check: "launch.flag", args: { env: "prod" }, powers: world("on"), ok: true },
      { check: "launch.flag", args: { env: "prod" }, powers: world("off"), ok: false },
      { check: "launch.flag", args: { env: "prod" }, powers: world("pending"), ok: null },
    ],
  }), []);
}
export const launchScenario = (spec: TelarSpecV1) =>
  scenario({ id: "acme/launch", title: "the flag closes the launch", spec, world: { process: [{ executable: "flags", stdout: "on" }] } })
    .open("$l", { protocol: "launch", data: { env: "prod" } }, { expect: { states: { $l: "live" } } }).build();
```

## Complete result

Save `installation.ts` with the plugin entry points (`declare` and `call`) and no Node-only imports:

```ts
// fold-start
import { scenario } from "telar/scenario";
import { check, contract, defineClass, defineInstallation, defineObserver, fields, installation, ObserverError, protocol, role, step, t, type StandardSchema } from "telar/spec";
const flagParams: StandardSchema<{ readonly executable: string }> = {
  "~standard": { version: 1, vendor: "acme", validate: (raw) => {
    const executable: unknown = typeof raw === "object" && raw !== null ? Reflect.get(raw, "executable") : undefined;
    return typeof executable === "string" && executable.length > 0 ? { value: { executable } } : { issues: [{ path: ["executable"], message: "required" }] };
  } },
};
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const launchIn = contract("launch-in", { env: t.string({ nonEmpty: true }) });
const launchData = fields({ env: t.string({ nonEmpty: true }) });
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
    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: "flags", args: ["launch.flag"] }] } } },
  }),
  pack: (_cfg, spec) => [
    scenario({ id: "acme/launch", title: "the flag closes the launch", spec, world: { process: [{ executable: "flags", stdout: "on" }] } })
      .open("$l", { protocol: launch, data: { env: "prod" } }, { expect: { states: { $l: "live" } } }).build(),
  ],
});
export const { declare, call } = acme;
```

Initialize `telar.config.ts`, check the installation and scenario, and run the Node contract proof (`observer.test.ts` from step 3) separately:

```sh
telar init ./installation.ts
cat <<'EOF' > telar.config.ts
import { "acme" as installation } from "./installation.ts";

export default installation.config({ name: "acme" });
EOF
telar check
node --input-type=module -e 'import { flag } from "./installation.ts"; import { proveFlag } from "./observer.test.ts"; proveFlag(flag);'
```

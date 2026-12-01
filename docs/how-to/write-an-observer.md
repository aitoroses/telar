# How to write an observer

An observer reads the world for an observed check and answers `true`, `false` or "not yet". This guide reads std's `command` observer as the example, runs it, then writes an observer of your own on the same API and proves it with the observer contract. See [Observers](../reference/observers.md) for the full contract and [ADR 0045](../adr/0045-an-observed-check-names-a-std-observer-and-the-host-reads-the-world-under-grants.md) for the decision.

## 1. Read std's command observer

`commandObserver` has no privilege: it is written with `defineObserver` from `telar/spec`, as yours will be ([packages/telar/src/std/observe-command.ts](../../packages/telar/src/std/observe-command.ts)). Its shape:

```ts
export const commandObserver = defineObserver({
  id: "telar.std/observe/command/1",
  params,                                        // a Standard Schema: { executable, args?, cwd? } or a byRepo/byProject table
  observe: ({ check, args, params }, powers) => {
    const entry = selectEntry(params, args);     // the table entry for the check's repo or project
    const out = powers.process({ executable: entry.executable, args: entry.args ?? [], stdin: JSON.stringify({ check, args }) });
    if (out.exitCode !== 0) throw new ObserverError("OBSERVER_COMMAND_FAILED", out.stderr.trim());
    return parseReply(out.stdout);               // { ok: true | false | null, evidence? }
  },
});
```

Three rules make it a good observer:
- **`ok: null` means "not yet".** The host writes nothing and asks again on the next pass. A "not yet" answer carries no evidence.
- **`observe` is a function of its input and powers.** It reads only the check, its args, its params and what its powers return. QuickJS has no `Date`. Use `parseIsoUtc` and `formatIsoUtc` from `telar/spec`.
- **A failure is an `ObserverError` with a code.** The host shows the code, message and fix on that check alone, and the pass goes on.

## 2. Run it

List it in your installation, and grant the executable under `telar.std`, the namespace of its id:

```ts
import { commandObserver } from "telar/std";

const healthy = check("health.ok", {
  input: repoIn,
  observe: { observer: "telar.std/observe/command/1", params: { executable: "/usr/local/bin/health", args: [] } },
});

export const acme = defineInstallation({
  name: "acme",
  observers: [commandObserver],
  capabilities: ["process"],
  spec: ({ name }) => installation({
    // …
    roster: { seating: {}, caps: {}, grants: { "telar.std": { process: [{ executable: "/usr/local/bin/health", args: [] }] } } },
  }),
});
```

`telar check` admits the params with the observer's schema. On each pass, `telar host` calls the observer for every awaited `health.ok` check and records `check-observed` with its evidence.

## 3. Write your own

Give it an id under your installation's namespace, a Standard Schema for its params, and an `observe`:

```ts
import { defineObserver, ObserverError } from "telar/spec";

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

List it in `defineInstallation({ observers: [flag] })`, and grant its executable under `roster.grants.acme`. The host grants every call under the namespace of the observer's id, whatever the request says. A `cwd` stays inside the checkout.

## 4. Prove it

Run the observer contract from `telar/contract` with fake powers, one case for each answer:

```ts
import { checkObserver } from "telar/contract";

expect(
  checkObserver(flag, {
    params: { executable: "flags" },
    invalidParams: [{ params: { executable: "" }, path: ["executable"] }],
    cases: [
      { check: "launch", args: {}, powers: world("on"), ok: true },
      { check: "launch", args: {}, powers: world("off"), ok: false },
      { check: "launch", args: {}, powers: world("pending"), ok: null },
    ],
  }),
).toEqual([]);
```

It checks the id, that bad params are refused at their path, each answer, that "not yet" carries no evidence, that evidence is well formed, that the same input and powers give the same answer, and that ungranted powers throw `GRANT_REFUSED`. All three std observers pass the same suite ([packages/telar/tests/observe-command.test.ts](../../packages/telar/tests/observe-command.test.ts) and [packages/telar/tests/observe-http.test.ts](../../packages/telar/tests/observe-http.test.ts)). For HTTP observers, declare `capabilities: ["network"]` and grant each `(method, pathPrefixes)` entry (and any `"env:NAME"` `secrets` for `bearerSecret`) under `roster.grants["telar.std"].network` (or your own namespace).

To prove what the host does with the answers, run the observer from a scenario. Give the scenario's world `process` stubs, and every awaited check is observed after each step, under the roster's grants ([Observers](../reference/observers.md#an-installations-observers)):

```ts
scenario({ id: "acme/launch", title: "the flag closes the launch", spec, world: { process: [{ executable: "flags", stdout: "on" }] } })
  .open("$l", { protocol: "launch", data: { env: "prod" } }, { expect: { states: { $l: "live" } } })
```

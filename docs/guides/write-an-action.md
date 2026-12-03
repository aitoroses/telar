# Write an action

Write an [action](../learn/02-protocols-and-needs.md#action) that creates a git tag, prove it with [`checkAction`](../reference/actions.md#declare-an-action), and wire it into an [installation](../learn/01-why-telar.md#installation) with process grants.

## What it assumes

- [01. Why telar](../learn/01-why-telar.md) — installations, cases, protocols, and steps.
- [02. Protocols and needs](../learn/02-protocols-and-needs.md) — contracts, roles, classes, effects, and actions.

## 1. Declare the action

Declare the [action](../learn/02-protocols-and-needs.md#action) with [`defineAction`](../reference/actions.md#declare-an-action), input and output [contracts](../learn/02-protocols-and-needs.md#contract), and [`ActionError`](../reference/actions.md#error-codes) refusals. See [Declare an action](../reference/actions.md#declare-an-action) for namespace, output validation, and repeat rules.

```ts
import { ActionError, contract, defineAction, t } from "telar/spec";

export const tag = defineAction({
  id: "acme/action/tag/1",
  input: contract("tag-in", { repoDir: t.string({ nonEmpty: true }), name: t.string({ nonEmpty: true }) }),
  output: contract("tagged", { name: t.string() }),
  run: ({ repoDir, name }, powers) => {
    if (name.startsWith("-")) throw new ActionError("INVALID_INPUT", `invalid tag ${name}`);
    const out = powers.process({ executable: "git", args: ["tag", name], cwd: repoDir });
    if (out.exitCode !== 0) throw new ActionError("GIT_COMMAND_FAILED", out.stderr.trim());
    return { name };
  },
});
```

## 2. Prove it with the action contract

Run [`checkAction`](../reference/actions.md#declare-an-action) with fake powers covering success and each refusal code ([Actions](../reference/actions.md#declare-an-action)).

```ts
// fold-start
import assert from "node:assert/strict";
import { checkAction } from "telar/contract";
import { fakeFiles, fakeRead, type RunnableAction, type WorldPowers } from "telar/spec";
const git = (exitCode: number): WorldPowers => ({
  roots: {}, files: fakeFiles(), read: fakeRead(),
  network: () => { throw new Error("unused"); },
  process: () => ({ exitCode, stdout: "", stderr: exitCode === 0 ? "" : "fatal: tag exists", startedAt: "2026-01-01T00:00:00Z", endedAt: "2026-01-01T00:00:01Z" }),
});
// fold-end
export function proveTag(action: RunnableAction): void {
  assert.deepEqual(
    checkAction(action, {
      cases: [
        { input: { repoDir: "repo", name: "v1" }, powers: git(0) },
        { input: { repoDir: "repo", name: "v1" }, powers: git(128), code: "GIT_COMMAND_FAILED" },
        { input: { repoDir: "repo", name: "--force" }, powers: git(0), code: "INVALID_INPUT" },
      ],
    }),
    [],
  );
}
```

## 3. Wire it and grant powers

List the action and any [`stdActions`](../reference/actions.md#std-actions) a [step](../learn/01-why-telar.md#step) calls in the [installation](../learn/01-why-telar.md#installation), declare `capabilities: ["process"]`, and grant each executable under `roster.grants` ([Grants and secrets](../reference/actions.md#grants-and-secrets)).

```ts
// fold-start
import { defineClass, defineInstallation, installation, protocol, role, step, type RunnableAction } from "telar/spec";
import { stdActions } from "telar/std";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const root = protocol("root", { data: {}, states: ["open", "done"], start: "open", final: ["done"], steps: [step("close", { from: "open", to: "done" })] });
// fold-end
export const wireAcme = (tagAction: RunnableAction) => defineInstallation({
  name: "acme", actions: [tagAction, stdActions.gitFetch], capabilities: ["process"],
  spec: ({ name }) => installation({
    name, roles: [lead], classes: [ops], root, protocols: [root],
    roster: {
      seating: {}, caps: {},
      grants: {
        acme: { process: [{ executable: "git", argsPrefix: ["tag"] }] },
        "telar.std": { process: [{ executable: "git", argsPrefix: ["fetch"] }] },
      },
    },
  }),
});
```

`telar check` and `telar host` refuse an unlisted action with `UNKNOWN_ACTION` ([Admission](../reference/actions.md#admission)), and refuse a `cwd` outside the configuration directory and granted roots with `CWD_OUTSIDE_ROOTS` ([Error codes](../reference/actions.md#error-codes)).

## Complete result

```ts
// fold-start
import assert from "node:assert/strict";
import { checkAction } from "telar/contract";
import { ActionError, contract, defineAction, defineClass, defineInstallation, fakeFiles, fakeRead, fields, installation, protocol, role, step, t, type WorldPowers } from "telar/spec";
import { stdActions } from "telar/std";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const releaseData = fields({ repoDir: t.string({ nonEmpty: true }), name: t.string({ nonEmpty: true }) });
const git = (exitCode: number): WorldPowers => ({
  roots: {}, files: fakeFiles(), read: fakeRead(), network: () => { throw new Error("unused"); },
  process: () => ({ exitCode, stdout: "", stderr: exitCode === 0 ? "" : "fatal: tag exists", startedAt: "2026-01-01T00:00:00Z", endedAt: "2026-01-01T00:00:01Z" }),
});
// fold-end
export const tag = defineAction({
  id: "acme/action/tag/1",
  input: contract("tag-in", { repoDir: t.string({ nonEmpty: true }), name: t.string({ nonEmpty: true }) }),
  output: contract("tagged", { name: t.string() }),
  run: ({ repoDir, name }, powers) => {
    if (name.startsWith("-")) throw new ActionError("INVALID_INPUT", `invalid tag ${name}`);
    const out = powers.process({ executable: "git", args: ["tag", name], cwd: repoDir });
    if (out.exitCode !== 0) throw new ActionError("GIT_COMMAND_FAILED", out.stderr.trim());
    return { name };
  },
});
const release = protocol("release", {
  data: releaseData, states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("tag", { from: "open", to: "done", then: [tag({ repoDir: releaseData.repoDir, name: releaseData.name })] })],
});
export const acme = defineInstallation({
  name: "acme", actions: [tag, stdActions.gitFetch], capabilities: ["process"],
  spec: ({ name }) => installation({
    name, roles: [lead], classes: [ops], root: release, protocols: [release],
    roster: {
      seating: {}, caps: {},
      grants: {
        acme: { process: [{ executable: "git", argsPrefix: ["tag"] }] },
        "telar.std": { process: [{ executable: "git", argsPrefix: ["fetch"] }] },
      },
    },
  }),
});
assert.deepEqual(checkAction(tag, { cases: [
  { input: { repoDir: "repo", name: "v1" }, powers: git(0) },
  { input: { repoDir: "repo", name: "v1" }, powers: git(128), code: "GIT_COMMAND_FAILED" },
  { input: { repoDir: "repo", name: "--force" }, powers: git(0), code: "INVALID_INPUT" },
] }), []);
```

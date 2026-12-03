<a id="how-to-write-an-action"></a>
# Write an action

Write an idempotent [action](../learn/02-protocols-and-needs.md#action) that creates a git tag, prove it with [`checkAction`](../reference/contract.md#checkaction), and wire it into an [installation](../learn/01-why-telar.md#installation) with process grants.

## What it assumes

- [01. Why telar](../learn/01-why-telar.md) — installations, cases, protocols, and steps.
- [02. Protocols and needs](../learn/02-protocols-and-needs.md) — contracts, roles, classes, effects, and actions.
- [Build an installation](../quickstart/build-an-installation.md#4-build-a-release-bundle) — the `telar` SDK alias installed and Node 22.18+ (or 24+) to run TypeScript contract proofs.

<a id="1-write-it"></a>
## 1. Declare the action

Declare the [action](../learn/02-protocols-and-needs.md#action) with [`defineAction`](../reference/actions.md#defineaction), input and output [contracts](../learn/02-protocols-and-needs.md#contract), and [`ActionError`](../reference/actions.md#actionerror) refusals. Require `commit` to be a full 40-character lowercase hex SHA so retries never re-resolve a moving ref such as `HEAD` into `TAG_CONFLICT`, and compare and tag the peeled commit SHA ([Declare an action](../reference/actions.md#declare-an-action)).

```ts
import { ActionError, contract, defineAction, t } from "telar/spec";

export const tag = defineAction({
  id: "acme/action/tag/1",
  input: contract("tag-in", { repoDir: t.string({ nonEmpty: true }), name: t.string({ nonEmpty: true }), commit: t.string({ nonEmpty: true }) }),
  output: contract("tagged", { name: t.string() }),
  run: ({ repoDir, name, commit }, powers) => {
    if (name.startsWith("-")) throw new ActionError("INVALID_INPUT", "flag-like tag name");
    if (!/^[0-9a-f]{40}$/.test(commit)) throw new ActionError("INVALID_INPUT", "commit must be a 40-character lowercase hex SHA");
    const want = powers.process({ executable: "git", args: ["rev-parse", "--verify", `${commit}^{commit}`], cwd: repoDir });
    if (want.exitCode !== 0) throw new ActionError("GIT_COMMAND_FAILED", want.stderr.trim());
    const sha = want.stdout.trim();
    const existing = powers.process({ executable: "git", args: ["rev-parse", "--verify", `refs/tags/${name}^{commit}`], cwd: repoDir });
    if (existing.exitCode === 0 && existing.stdout.trim() === sha) return { name };
    if (existing.exitCode === 0) throw new ActionError("TAG_CONFLICT", `tag ${name} points to ${existing.stdout.trim()}`);
    const out = powers.process({ executable: "git", args: ["tag", name, sha], cwd: repoDir });
    if (out.exitCode !== 0) throw new ActionError("GIT_COMMAND_FAILED", out.stderr.trim());
    return { name };
  },
});
```

<a id="2-prove-it"></a>
## 2. Prove it with the action contract

Save a Node test module (`action.test.ts`), separate from the QuickJS installation module, and run [`checkAction`](../reference/contract.md#checkaction) with a stateful fake that advances `HEAD` after creating the tag and peels an annotated tag object to its commit so the proof covers retries, annotated-tag object IDs, and symbolic-ref refusals ([Actions](../reference/actions.md#declare-an-action)).

```ts
// fold-start
import assert from "node:assert/strict";
import { checkAction } from "telar/contract";
import { fakeFiles, fakeRead, type RunnableAction, type WorldPowers } from "telar/spec";
const shaA = "a".repeat(40);
const shaB = "b".repeat(40);
const tagObj = "c".repeat(40);
const missing = "0".repeat(40);
const out = (exitCode: number, stdout = "", stderr = "") => ({ exitCode, stdout, stderr, startedAt: "2026-01-01T00:00:00Z", endedAt: "2026-01-01T00:00:01Z" });
const git = (initial: readonly (readonly [string, string])[] = []): WorldPowers => {
  const tags = new Map(initial);
  const peel = new Map([[shaA, shaA], [shaB, shaB], [tagObj, shaA]]);
  let head = shaA;
  return {
    roots: {}, files: fakeFiles(), read: fakeRead(), network: () => { throw new Error("unused"); },
    process: ({ args = [] }) => {
      const [cmd, a1 = "", a2 = ""] = args;
      if (cmd === "rev-parse") {
        if (a2.startsWith("refs/tags/")) { const hit = tags.get(a2.slice(10, -9)); return hit === undefined ? out(128, "", "fatal: missing") : out(0, `${hit}\n`); }
        const target = a2 === "HEAD^{commit}" ? head : peel.get(a2.slice(0, -9));
        return target === undefined ? out(128, "", "fatal: unknown") : out(0, `${target}\n`);
      }
      if (a2 === tagObj) return out(128, "", "fatal: no tag message?");
      if (tags.has(a1)) return out(128, "", "fatal: tag exists");
      tags.set(a1, a2);
      head = shaB;
      return out(0);
    },
  };
};
// fold-end
export function proveTag(action: RunnableAction): void {
  assert.deepEqual(checkAction(action, { cases: [
    { input: { repoDir: "repo", name: "v1", commit: shaA }, powers: git() },
    { input: { repoDir: "repo", name: "v1", commit: tagObj }, powers: git() },
    { input: { repoDir: "repo", name: "v1", commit: shaB }, powers: git([["v1", shaA]]), code: "TAG_CONFLICT" },
    { input: { repoDir: "repo", name: "v1", commit: missing }, powers: git(), code: "GIT_COMMAND_FAILED" },
    { input: { repoDir: "repo", name: "v1", commit: "HEAD" }, powers: git(), code: "INVALID_INPUT" },
    { input: { repoDir: "repo", name: "--force", commit: shaA }, powers: git(), code: "INVALID_INPUT" },
  ] }), []);
}
```

<a id="3-wire-it"></a>
## 3. Wire it and grant powers

List the action and any [`stdActions`](../reference/actions.md#stdactions) a [step](../learn/01-why-telar.md#step) calls in the [installation](../learn/01-why-telar.md#installation), declare `capabilities: ["process"]`, and grant each executable under `roster.grants` ([Admission](../reference/actions.md#admission), [Grants and secrets](../reference/actions.md#grants-and-secrets), [Error codes](../reference/actions.md#error-codes)).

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
    roster: { seating: {}, caps: {}, grants: {
      acme: { process: [{ executable: "git", argsPrefix: ["rev-parse", "--verify"] }, { executable: "git", argsPrefix: ["tag"] }] },
      "telar.std": { process: [{ executable: "git", argsPrefix: ["fetch"] }] },
    } },
  }),
});
```

## Complete result

Save `installation.ts` with the plugin entry points (`declare` and `call`) and no Node-only imports:

```ts
// fold-start
import { ActionError, contract, defineAction, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from "telar/spec";
import { stdActions } from "telar/std";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const releaseData = fields({ repoDir: t.string({ nonEmpty: true }), name: t.string({ nonEmpty: true }), commit: t.string({ nonEmpty: true }) });
// fold-end
export const tag = defineAction({
  id: "acme/action/tag/1",
  input: contract("tag-in", { repoDir: t.string({ nonEmpty: true }), name: t.string({ nonEmpty: true }), commit: t.string({ nonEmpty: true }) }),
  output: contract("tagged", { name: t.string() }),
  run: ({ repoDir, name, commit }, powers) => {
    if (name.startsWith("-")) throw new ActionError("INVALID_INPUT", "flag-like tag name");
    if (!/^[0-9a-f]{40}$/.test(commit)) throw new ActionError("INVALID_INPUT", "commit must be a 40-character lowercase hex SHA");
    const want = powers.process({ executable: "git", args: ["rev-parse", "--verify", `${commit}^{commit}`], cwd: repoDir });
    if (want.exitCode !== 0) throw new ActionError("GIT_COMMAND_FAILED", want.stderr.trim());
    const sha = want.stdout.trim();
    const existing = powers.process({ executable: "git", args: ["rev-parse", "--verify", `refs/tags/${name}^{commit}`], cwd: repoDir });
    if (existing.exitCode === 0 && existing.stdout.trim() === sha) return { name };
    if (existing.exitCode === 0) throw new ActionError("TAG_CONFLICT", `tag ${name} points to ${existing.stdout.trim()}`);
    const out = powers.process({ executable: "git", args: ["tag", name, sha], cwd: repoDir });
    if (out.exitCode !== 0) throw new ActionError("GIT_COMMAND_FAILED", out.stderr.trim());
    return { name };
  },
});
const release = protocol("release", {
  data: releaseData, states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("tag", { from: "open", to: "done", then: [tag({ repoDir: releaseData.repoDir, name: releaseData.name, commit: releaseData.commit })] })],
});
export const acme = defineInstallation({
  name: "acme", actions: [tag, stdActions.gitFetch], capabilities: ["process"],
  spec: ({ name }) => installation({
    name, roles: [lead], classes: [ops], root: release, protocols: [release],
    roster: { seating: {}, caps: {}, grants: {
      acme: { process: [{ executable: "git", argsPrefix: ["rev-parse", "--verify"] }, { executable: "git", argsPrefix: ["tag"] }] },
      "telar.std": { process: [{ executable: "git", argsPrefix: ["fetch"] }] },
    } },
  }),
});
export const { declare, call } = acme;
```

Initialize `telar.config.ts`, check the installation, and run the Node contract proof (`action.test.ts` from step 2) separately:

```sh
telar init ./installation.ts
cat <<'EOF' > telar.config.ts
import { "acme" as installation } from "./installation.ts";

export default installation.config({ name: "acme" });
EOF
telar check
node --input-type=module -e 'import { tag } from "./installation.ts"; import { proveTag } from "./action.test.ts"; proveTag(tag);'
```

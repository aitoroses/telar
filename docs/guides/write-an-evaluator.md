<a id="how-to-write-an-evaluator"></a>
# Write an evaluator

Write a pure installation evaluator for a computed [check](../learn/02-protocols-and-needs.md#check), prove it with [`checkEvaluator`](../reference/contract.md#checkevaluator), and wire it into an [installation](../learn/01-why-telar.md#installation).

## What it assumes

- [01. Why telar](../learn/01-why-telar.md) — installations, trails, protocols, and steps.
- [02. Protocols and needs](../learn/02-protocols-and-needs.md) — contracts, needs, and checks.
- [Build an installation](../quickstart/build-an-installation.md#4-build-a-release-bundle) — the `telar` SDK alias installed and Node 22.18+ (or 24+) to run TypeScript contract proofs.

<a id="1-write-it"></a>
## 1. Declare the evaluator

Declare the evaluator with [`defineEvaluator`](../reference/evaluators.md#defineevaluator). Throw [`EvaluatorError`](../reference/evaluators.md#evaluatorerror) for arguments it cannot judge. See [Evaluators](../reference/evaluators.md#declare-an-installation-evaluator) for purity, replay trust, return shape, and why std's [`ladder`](../reference/std.md#ladder) and `compare` stay in Rust ([Two kinds](../reference/evaluators.md#two-kinds)).

```ts
import { defineEvaluator } from "telar/spec";

export const majority = defineEvaluator({
  id: "acme/evaluator/majority/1",
  evaluate: ({ votes }) => {
    const list = Array.isArray(votes) ? votes : [];
    const yes = list.filter((v) => v === true).length;
    return yes * 2 > list.length ? { holds: true, evidence: `${String(yes)} of ${String(list.length)}` } : { holds: false };
  },
});
```

<a id="2-prove-it"></a>
## 2. Prove it with the evaluator contract

Save a Node test module (`evaluator.test.ts`), separate from the QuickJS installation module, and run [`checkEvaluator`](../reference/contract.md#checkevaluator) with cases reaching both `holds: true` and `holds: false` ([The contract](../reference/evaluators.md#the-contract)).

```ts
import assert from "node:assert/strict";
import { checkEvaluator } from "telar/contract";
import type { AnyEvaluator } from "telar/spec";

export function proveMajority(evaluator: AnyEvaluator): void {
  assert.deepEqual(checkEvaluator(evaluator, { cases: [
    { args: { votes: [true, true, false] }, holds: true },
    { args: { votes: [true, false] }, holds: false },
  ] }), []);
}
```

<a id="3-wire-it"></a>
## 3. Wire it into a check and installation

Name the evaluator's id in a computed [check](../learn/02-protocols-and-needs.md#check) whose input [contract](../learn/02-protocols-and-needs.md#contract) types the arguments, then list the evaluator in the [installation](../learn/01-why-telar.md#installation) ([Refusals](../reference/evaluators.md#refusals)).

```ts
// fold-start
import { check, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t, type AnyEvaluator } from "telar/spec";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
// fold-end
const votesInput = contract("votes", { votes: t.array(t.boolean(), { nonEmpty: true }) });
export function wireAcme(evaluator: AnyEvaluator) {
  const decided = check("acme.majority", { input: votesInput, evaluator: evaluator.id });
  const voteData = fields({ votes: t.array(t.boolean(), { nonEmpty: true }) });
  const vote = protocol("vote", {
    data: voteData, states: ["open", "passed"], start: "open", final: ["passed"],
    steps: [step("pass", { from: "open", to: "passed", needs: [decided({ votes: voteData.votes })] })],
  });
  return defineInstallation({
    name: "acme", evaluators: [evaluator],
    spec: ({ name }) => installation({ name, roles: [lead], classes: [ops], root: vote, protocols: [vote], roster: { seating: {}, caps: {}, grants: {} } }),
  });
}
```

## Complete result

Save `installation.ts` with the plugin entry points (`declare` and `call`) and no Node-only imports:

```ts
// fold-start
import { check, contract, defineClass, defineEvaluator, defineInstallation, fields, installation, protocol, role, step, t } from "telar/spec";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const votesInput = contract("votes", { votes: t.array(t.boolean(), { nonEmpty: true }) });
const voteData = fields({ votes: t.array(t.boolean(), { nonEmpty: true }) });
// fold-end
export const majority = defineEvaluator({
  id: "acme/evaluator/majority/1",
  evaluate: ({ votes }) => {
    const list = Array.isArray(votes) ? votes : [];
    const yes = list.filter((v) => v === true).length;
    return yes * 2 > list.length ? { holds: true, evidence: `${String(yes)} of ${String(list.length)}` } : { holds: false };
  },
});
const decided = check("acme.majority", { input: votesInput, evaluator: majority.id });
const vote = protocol("vote", {
  data: voteData, states: ["open", "passed"], start: "open", final: ["passed"],
  steps: [step("pass", { from: "open", to: "passed", needs: [decided({ votes: voteData.votes })] })],
});
export const acme = defineInstallation({
  name: "acme", evaluators: [majority],
  spec: ({ name }) => installation({ name, roles: [lead], classes: [ops], root: vote, protocols: [vote], roster: { seating: {}, caps: {}, grants: {} } }),
});
export const { declare, call } = acme;
```

Initialize `telar.config.ts`, check the installation, and run the Node contract proof (`evaluator.test.ts` from step 2) separately:

```sh
telar init ./installation.ts
cat <<'EOF' > telar.config.ts
import { "acme" as installation } from "./installation.ts";

export default installation.config({ name: "acme" });
EOF
telar check
node --input-type=module -e 'import { majority } from "./installation.ts"; import { proveMajority } from "./evaluator.test.ts"; proveMajority(majority);'
```

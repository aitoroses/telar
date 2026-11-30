# How to write an evaluator

An evaluator decides a computed check from the check's arguments. This guide writes one, proves it with the evaluator contract, and wires it into an installation. See [Evaluators](../reference/evaluators.md) for the full contract. std's `ladder` and `compare` are core vocabulary in Rust, so this guide writes its own evaluator instead.

## 1. Write it

A majority vote holds when more than half of `votes` are `true`:

```ts
import { defineEvaluator } from "telar/spec";

export const majority = defineEvaluator({
  id: "acme/evaluator/majority/1",
  evaluate: ({ votes }) => {
    const list = Array.isArray(votes) ? votes : [];
    const yes = list.filter((v) => v === true).length;
    return yes * 2 > list.length
      ? { holds: true, evidence: `${yes} of ${list.length}` }
      : { holds: false };
  },
});
```

Three rules make it a good evaluator:
- **The namespace is yours.** The id is `<installation>/evaluator/<name>/<v>`. A change to what it decides is a new version.
- **It reads only its args.** telar records one call's answer and replay trusts it, so the same args must always give the same answer.
- **It returns exactly `{ holds, evidence? }`.** Leave `evidence` out rather than sending an empty string.

## 2. Prove it

Run the contract in your tests. Give it cases that reach both outcomes, so an evaluator that always holds cannot pass:

```ts
import { checkEvaluator } from "telar/contract";
import { expect, it } from "vitest";
import { majority } from "./majority.ts";

it("passes the evaluator contract", () => {
  expect(
    checkEvaluator(majority, {
      cases: [
        { args: { votes: [true, true, false] }, holds: true },
        { args: { votes: [true, false] }, holds: false },
      ],
    }),
  ).toEqual([]);
});
```

## 3. Wire it

List it in the installation and name its id in the check. The check's `input` types the args:

```ts
const votesInput = contract("votes", { votes: t.array(t.boolean(), { nonEmpty: true }) });
const decided = check("acme.majority", { input: votesInput, evaluator: majority.id });

export const acme = defineInstallation({ name: "acme", evaluators: [majority], spec: … });
```

`telar check` runs your scenarios through the evaluator. A check that names a retired `ns.name` id is refused with `EVALUATOR_ID_RENAMED` and the id to use.

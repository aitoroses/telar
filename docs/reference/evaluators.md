# Evaluators

An evaluator decides a computed check. A check names it with `check(id, { input, evaluator })`. When a step needs the check, the engine resolves the need's arguments, calls the evaluator, and records the answer as `check-observed` with method `computed` ([ADR 0028](../adr/0028-a-check-is-observed-from-the-world-or-computed-by-a-named-evaluator.md)).

## Two kinds

| Kind | Id | Where it runs | On replay |
| --- | --- | --- | --- |
| std, core vocabulary | `telar.std/<name>/<v>`: `telar.std/ladder/1`, `telar.std/compare/1` | in Rust, inside the engine | replay runs it again and refuses the trail if the answer differs |
| installation | `<installation>/evaluator/<name>/<v>` | in the installation's QuickJS, through the `evaluator:<id>` fill point | replay reads the recorded answer |

The std evaluators are core vocabulary, not a seam. Replay re-proves them, so a trail that the live engine could never have written is refused. That guarantee is why they stay in Rust, and why their ids never change: live trails name them, and replay resolves the id.

## Declare an installation evaluator

Declare it with `defineEvaluator` from `telar/spec`, list it in `defineInstallation({ evaluators })`, and name it in a check:

```ts
const majority = defineEvaluator({
  id: "acme/evaluator/majority/1",
  evaluate: ({ votes }) => {
    const list = Array.isArray(votes) ? votes : [];
    const yes = list.filter((v) => v === true).length;
    return yes * 2 > list.length ? { holds: true, evidence: `${yes} of ${list.length}` } : { holds: false };
  },
});

const majorityCheck = check("acme.majority", { input: votesInput, evaluator: majority.id });

export const acme = defineInstallation({ name: "acme", evaluators: [majority], spec: … });
```

| Field | Type | Rule |
| --- | --- | --- |
| `id` | `<installation>/evaluator/<name>/<v>` | The namespace is the installation's name |
| `evaluate` | `(args) => { holds: boolean; evidence?: string }` | A function of `args` only. `evidence`, when present, is a non-empty string. Throw `EvaluatorError(code, message)` for args it cannot judge |

The check's `input` contract types the args, so the evaluator declares no schema of its own. `evaluate` must be pure, because telar records one call's answer and replay trusts it. QuickJS gives it no clock, network or files.

## The contract

`checkEvaluator(evaluator, { cases })` from `telar/contract` returns every violation of what telar relies on:

| Rule | Holds when |
| --- | --- |
| `id` | The id has the form `<installation>/evaluator/<name>/<v>` |
| `shape` | Each result is exactly `{ holds, evidence? }` |
| `pure` | Two evaluations of the same args give the same result |
| `decides` | Each case gives its expected `holds`, and the cases reach both outcomes |

## Refusals

| Code | When | Fix |
| --- | --- | --- |
| `EVALUATOR_ID_RENAMED` | At `telar check` and `telar host` start, a check names a retired plugin id `ns.name` | Declare it with `defineEvaluator({ id: "<ns>/evaluator/<name>/1" })` and name that id in the check |
| `INVALID_EVALUATOR` | `defineEvaluator` gets a malformed id, `defineInstallation` gets an evaluator outside its namespace, or `fills` holds a raw `check:` or `evaluator:` point | Use `defineEvaluator` and list it in `evaluators` |
| `INVALID_EVALUATION` | `evaluate` returned something other than `{ holds, evidence? }` | Return exactly that shape |

A bundle that still declares a `check:<ns>.<name>` fill is refused when telar loads it, with the evaluator id to use.

## Validators are not a seam yet

Validators (`telar.std/prose/1`, `telar.std/brief/1`, `telar.std/brief/2`, `telar.std/iso-utc/1`) are core vocabulary too. Replay runs them again on every answer and message payload, and core rendering uses `brief/2` to render text. Making them fillable needs a change to a core trait and a prototype. That waits for an installation that needs its own validator.

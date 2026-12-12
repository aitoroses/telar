# Evaluators

An [evaluator](../learn/04-world-and-powers.md#evaluator) decides a computed [check](../learn/02-protocols-and-needs.md#check). A check names it with `check(id, { input, evaluator })`; when a [step](../learn/01-why-telar.md#step) needs the check, the engine resolves the arguments, calls the evaluator, and records `check-observed` with method `computed` ([ADR 0028](../adr/0028-a-check-is-observed-from-the-world-or-computed-by-a-named-evaluator.md)). For a walkthrough, see [Write an evaluator](../guides/write-an-evaluator.md).

## Two kinds

| Kind | Id | Where it runs | On replay |
| --- | --- | --- | --- |
| std, core vocabulary | `telar.std/<name>/<v>`: `telar.std/ladder/1`, `telar.std/compare/1` | in Rust, inside the engine | replay runs it again and refuses the trail if the answer differs |
| installation | `<installation>/evaluator/<name>/<v>` | in the installation's QuickJS, through the `evaluator:<id>` fill point | replay reads the recorded answer |

The std evaluators are core vocabulary, not a seam. Replay re-proves them, so a trail that the live engine could never have written is refused. That guarantee is why they stay in Rust, and why their ids never change: live trails name them, and replay resolves the id.

## Declare an installation evaluator

Declare it with `defineEvaluator` from `telar/spec`, list it in `defineInstallation({ evaluators })`, and name it in a check:

```ts
import { check, defineEvaluator, defineInstallation, type Installation, type StructContract, type TypeDef } from "telar/spec";
declare const votesInput: StructContract<"votes", { readonly votes: TypeDef<readonly boolean[]> }>;
declare const spec: () => Installation;
const majority = defineEvaluator({
  id: "acme/evaluator/majority/1",
  evaluate: ({ votes }) => {
    const list = Array.isArray(votes) ? votes : [];
    const yes = list.filter((v) => v === true).length;
    return yes * 2 > list.length ? { holds: true, evidence: `${yes} of ${list.length}` } : { holds: false };
  },
});

const majorityCheck = check("acme.majority", { input: votesInput, evaluator: majority.id });

export const acme = defineInstallation({ name: "acme", evaluators: [majority], spec });
void majorityCheck;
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

The standard validators run on every answer and message payload, including during replay. A [schema](../learn/02-protocols-and-needs.md#schema) names a validator by id. Installations can select a registered validator. Adding a plugin seam for custom validators would require a change to the core trait.

The text validators are `telar.std/prose/1`, `telar.std/brief/1`, `telar.std/brief/2` and `telar.std/iso-utc/1`. The core also uses `brief/2` to render text.

| Work reference validator | Accepted strings |
| --- | --- |
| `telar.std/issue-ref/1` | `owner/repo#number`, such as `example/project#1`. The owner uses ASCII letters, digits and interior hyphens. The repository uses ASCII letters, digits, hyphens, dots and underscores, except for `.` and `..` alone. The issue number is a positive decimal integer without leading zeros. |
| `telar.std/work-target/1` | `group:` followed by a qualified issue reference, or `case:` followed by a valid case id, such as `group:example/project#1` or `case:c-000009`. |

## API entries

### `EvaluatorError`
```ts
import { EvaluatorError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof EvaluatorError>, [code: string, message: string]>, Eq<Flat<EvaluatorError>, Flat<Omit<Error, "name"> & { readonly name: string; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "EvaluatorError"`) thrown by an evaluator or [`defineEvaluator`](#defineevaluator) with `code` (such as `INVALID_EVALUATOR` or `INVALID_EVALUATION`) and `message`. See [Evaluator](../learn/04-world-and-powers.md#evaluator).

### `defineEvaluator`
```ts
import { defineEvaluator, type Evaluation, type Evaluator, type EvaluatorArgs, type EvaluatorId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defineEvaluator, <const Id extends EvaluatorId>(input: { readonly id: Id; readonly evaluate: (args: EvaluatorArgs) => Evaluation }) => Evaluator<Id>> = true;
```
Declares a frozen pure [`Evaluator`](#evaluator) from `id` (`<installation>/evaluator/<name>/<v>`) and `evaluate`; throws [`EvaluatorError`](#evaluatorerror) (`INVALID_EVALUATOR`) on a bad id. See [Evaluator](../learn/04-world-and-powers.md#evaluator).

### `isValidEvaluatorId`
```ts
import { isValidEvaluatorId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof isValidEvaluatorId, (id: string) => boolean> = true;
```
Returns `true` when `id` matches `<installation>/evaluator/<name>/<v>` (lowercase alphanumeric/hyphens and positive integer version). See [Evaluator](../learn/04-world-and-powers.md#evaluator).

### `AnyEvaluator`
```ts
import type { AnyEvaluator, Evaluator } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyEvaluator, Evaluator> = true;
```
Type-erased alias for [`Evaluator`](#evaluator) accepted by `defineInstallation({ evaluators })` and `checkEvaluator`. See [Evaluator](../learn/04-world-and-powers.md#evaluator).

### `Evaluation`
```ts
import type { Evaluation } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Evaluation, { readonly holds: boolean; readonly evidence?: string }> = true;
```
Result returned by an evaluator (`holds: boolean` and optional non-empty `evidence` string). See [Evaluator](../learn/04-world-and-powers.md#evaluator) and [Check](../learn/02-protocols-and-needs.md#check).

### `Evaluator`
```ts
import type { Evaluation, Evaluator, EvaluatorArgs } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Evaluator<"acme/evaluator/e/1">, { readonly id: "acme/evaluator/e/1"; readonly evaluate: (args: EvaluatorArgs) => Evaluation }> = true;
```
Declared installation evaluator interface pairing a typed [`EvaluatorId`](#evaluatorid) with a pure `evaluate(args)` function. See [Evaluator](../learn/04-world-and-powers.md#evaluator).

### `EvaluatorArgs`
```ts
import type { EvaluatorArgs } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<EvaluatorArgs, Readonly<Record<string, unknown>>> = true;
```
Readonly argument map passed to an evaluator's `evaluate` function after the engine resolves a check's input fields. See [Check](../learn/02-protocols-and-needs.md#check) and [Evaluator](../learn/04-world-and-powers.md#evaluator).

### `EvaluatorId`
```ts
import type { EvaluatorId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<EvaluatorId, `${string}/evaluator/${string}/${number}`> = true;
```
Template literal string type `<installation>/evaluator/<name>/<v>` identifying an installation evaluator. See [Evaluator](../learn/04-world-and-powers.md#evaluator).

### `StdEvaluatorId`
```ts
import type { StdEvaluatorId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<StdEvaluatorId, `telar.std/${string}/${number}`> = true;
```
Template literal string type `telar.std/<name>/<v>` identifying a built-in Rust evaluator (`telar.std/ladder/1`, `telar.std/compare/1`). See [Evaluator](../learn/04-world-and-powers.md#evaluator).

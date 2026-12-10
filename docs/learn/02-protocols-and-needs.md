# 02. Protocols and needs

A bare state graph cannot reject malformed input, enforce who holds authority, require outside evidence, or stop infinite loops. `telar/spec` adds typed data, participants, gates, state updates, and loop limits as plain data on each [protocol](01-why-telar.md#protocol).

## Schema

A **schema** is the type of what an [installation](01-why-telar.md#installation) works with: a [protocol](01-why-telar.md#protocol)'s [case](01-why-telar.md#case) data, inputs, and outputs. Schemas are data with no expression language ([ADR 0010](../adr/0010-the-spec-is-data-with-no-expression-language.md)).

Build schemas with [`t`](../reference/spec-schema.md#t) (`t.string`, `t.boolean`, `t.int`, `t.enum`, `t.array`, `t.struct`, `t.optional`, `t.union`). Use [`fields`](../reference/spec-schema.md#fields) to declare a protocol's case data, and wrap engine-managed fields in [`engine`](../reference/spec-schema.md#engine) so callers cannot forge them when opening a case.

## Contract

A **contract** is a named [schema](#schema) with a stable identifier and typed field handles, declared with [`contract`](../reference/spec-schema.md#contract). Using a contract inside another schema registers it once by name instead of duplicating its shape.

```ts
import { contract, engine, fields, t } from "telar/spec";

export const repoHead = contract("repo-head", {
  repo: t.string({ nonEmpty: true }),
  head: t.string({ nonEmpty: true }),
});

export const verdict = contract("verdict", {
  note: t.string({ nonEmpty: true }),
});

export const changeData = fields({
  repo: t.string({ nonEmpty: true }),
  head: t.string({ nonEmpty: true }),
  note: engine(t.optional(t.string({ nonEmpty: true }))),
});
```

## Role

A **role** is what a participant answers for, and the replies it may give.

## Class

A **class** declares which [roles](#role) must authorize a governed operation. The [installation](01-why-telar.md#installation) names its classes with [`defineClass`](../reference/spec-core.md#defineclass), and `telar` enforces them wherever required.

## Need

A **need** is a requirement that must hold before a [step](01-why-telar.md#step) can move a [case](01-why-telar.md#case). Every need in a step's `needs` array must hold together. The core knows three kinds of need:

### Check

A **check** reads evidence from outside `telar` or computes a pass/fail result from case data ([ADR 0028](../adr/0028-a-check-is-observed-from-the-world-or-computed-by-a-named-evaluator.md)). Declare a check with [`check`](../reference/spec-core.md#check) and call it inside a step's `needs`.

### Answer

An **answer** pays a [role](#role)'s obligation in the shape of a [contract](#contract). Declare an answer need with [`answer`](../reference/spec-core.md#answer).

### Authorization

An **authorization** requires a [class](#class) before a [step](01-why-telar.md#step) can move. Declare an authorization need with [`authorize`](../reference/spec-core.md#authorize).

<details>
<summary>Aside: why the core knows three kinds of need (ADR 0011)</summary>

[ADR 0011](../adr/0011-the-core-knows-three-kinds-of-need.md) fixes the core need vocabulary to checks, answers, and authorizations. Judgments, scores, votes, rankings, auctions, and estimates are not core need kinds. Each is an answer with a user-land contract. Structural guards (such as waiting for child cases with [`childrenEnded`](../reference/spec-core.md#childrenended), [`childrenIn`](../reference/spec-core.md#childrenin), [`childrenEndedIn`](../reference/spec-core.md#childrenendedin), or [`anyChildEndedIn`](../reference/spec-core.md#anychildendedin)) coordinate case graphs without adding domain judgment kinds to the engine.

</details>

## Effect

An **effect** is what a [step](01-why-telar.md#step) makes happen once its [needs](#need) hold. Steps record values into [case](01-why-telar.md#case) fields with [`set`](../reference/spec-core.md#set) (or [`append`](../reference/spec-core.md#append)), open or end child subtrees with [`openChild`](../reference/spec-core.md#openchild) and [`cancelChildren`](../reference/spec-core.md#cancelchildren), and trigger declared side effects listed in `then`.

## Action

An **action** is an [effect](#effect) that changes something outside `telar`, declared with [`defineAction`](../reference/actions.md#defineaction). Each action declares its input and output [contracts](#contract), an optional governing [class](#class), and its `run` implementation.

## Bound

A **bound** is the most times a [step](01-why-telar.md#step) may move a [case](01-why-telar.md#case). Declare a bound with [`bound`](../reference/spec-core.md#bound), either inline on one step or named and shared across steps, with `max` and an `onLimit` [role](#role).

Every cycle in a [protocol](01-why-telar.md#protocol) must pass a bound so every case can end. Past the limit, `telar` records `bound-limit-reached` on first hit and hands control to `onLimit` ([ADR 0041](../adr/0041-a-reached-bound-records-a-fact-on-first-hit-and-opens-its-linked-step.md)).

```ts
import {
  answer,
  authorize,
  bound,
  check,
  contract,
  defineAction,
  defineClass,
  engine,
  fields,
  fromAnswer,
  protocol,
  set,
  step,
  t,
  type Role,
} from "telar/spec";

const repoHead = contract("repo-head", {
  repo: t.string({ nonEmpty: true }),
  head: t.string({ nonEmpty: true }),
});
const empty = contract("empty", {});
const decision = contract(
  "decision",
  t.union({
    Ship: { note: t.string({ nonEmpty: true }) },
    Retry: { reason: t.string({ nonEmpty: true }) },
  }),
);
const ciGreen = check("ci.green", { input: repoHead });
const data = fields({
  repo: t.string({ nonEmpty: true }),
  head: t.string({ nonEmpty: true }),
  note: engine(t.optional(t.string({ nonEmpty: true }))),
});

export function releaseProtocol(lead: Role) {
  const releaseClass = defineClass("release", { authorized: [lead] });
  const deploy = defineAction({
    id: "demo/action/deploy/1",
    input: repoHead,
    output: empty,
    class: releaseClass,
    run: () => ({}),
  });

  return protocol("release", {
    data,
    states: ["open", "shipped"],
    start: "open",
    final: ["shipped"],
    steps: [
      step("retry", {
        from: "open",
        to: "open",
        needs: [answer(lead, decision, ["Retry"])],
        bound: bound({ max: 2, onLimit: lead }),
      }),
      step("ship", {
        from: "open",
        to: "shipped",
        needs: [
          ciGreen({ repo: data.repo, head: data.head }),
          answer(lead, decision, ["Ship"]),
          authorize(releaseClass),
        ],
        then: [set(data.note, fromAnswer("note")), deploy({ repo: data.repo, head: data.head })],
      }),
    ],
  });
}
```

## Withdraw

A protocol can declare an optional **`withdraw`** rule on [`protocol`](../reference/spec-core.md#protocol) so an authorized [role](#role) can end an open [case](01-why-telar.md#case) outside the normal [step](01-why-telar.md#step) path ([ADR 0068](../adr/0068-telar-wait-and-telar-withdraw-amend-the-verb-set.md)).

- `roles`: one role or a non-empty list of roles allowed to withdraw.
- `states` (optional): non-final states where withdrawal is allowed; when omitted, any non-final state is allowed. Requests outside `states` are refused with `WITHDRAW_NOT_ALLOWED_IN_STATE` and carry the rendered [`guide`](../reference/spec-core.md#guide) if declared.
- `then` (optional): cleanup [effects](#effect) (`record-data`, `emit-message`, `call-action`) that run before the case is cancelled; `open-child`, `cancel-children`, and `$answer` references are rejected.

Running [`telar withdraw`](../reference/cli.md#telar-withdraw) records `case-withdrawn`, executes `withdraw.then`, cancels all open descendants in post-order, and cancels the case in one batch. Declared cleanup [actions](#action) stay pending for the host to execute after cancellation.

## Slot

A **slot** is a named concurrency limit declared on a [protocol](01-why-telar.md#protocol) via `slots` (mapping each slot name to the non-final states that occupy it) and guarded on transitions with [`slot`](../reference/spec-core.md#slot).

Slot capacities live in the roster (`roster.slots` or `slots` in `telar.config.ts`) and are adopted onto the [trail](01-why-telar.md#trail) on `spec-adopted` so replay always checks each batch under the capacity in force then. An omitted slot capacity is unlimited. When capacity frees up, cases returning to a slot they occupied before are admitted ahead of new cases, and ties break in FIFO order of state entry.

## Ref

A **ref** is a claim on the [trail](01-why-telar.md#trail) that something exists elsewhere, such as a URL, commit, pull request, [case](01-why-telar.md#case), fact, or path ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)).

`telar` validates only a ref's [schema](#schema) shape (for example [`caseRef`](../reference/spec-schema.md#caseref) or a branded `t.string`) and never stores, fetches, or reads what it names. When existence must hold before a [step](01-why-telar.md#step) moves, pair the ref with a [check](#check).

```ts
import { caseRef, contract, t } from "telar/spec";

export const linkRef = contract("link-ref", {
  relatedCase: caseRef,
  commit: t.string({ nonEmpty: true, brand: "CommitSha" }),
});
```

## What this unlocks

A protocol now defines what must happen, who may authorize it, and how loops terminate. Next, [03. Roles, seats, and views](03-roles-seats-and-views.md) explains how live participants hold credentials, owe work, see only their allowed slice of the trail, and exchange messages.

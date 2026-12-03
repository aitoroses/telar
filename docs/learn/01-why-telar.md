# 01. Why telar

Work involving multiple participants and external checks breaks down when its rules live only in prompts, chat logs, or ad-hoc scripts. State drifts from what actually happened, skipped gates go unnoticed, and no one can prove why a decision took place.

`telar` solves this by separating a generic engine from your team's rules. You declare states and valid transitions as data, and `telar` records every move in one append-only log. Any transition that violates the declared rules is refused before it enters the log.

## Installation

An **installation** is one system specified for `telar`. It declares its rules and structure as data.

`telar` itself knows only engine concepts. Domain structures such as a release pipeline, a review desk, or a guild live inside an installation rather than in `telar`.

## Trail

The **trail** is the append-only record of everything that happened, stored in one SQLite file. It is the only state.

`telar` never updates a mutable status row in place. Current state always comes from replaying the trail from the first entry.

<details>
<summary>Aside: deterministic replay</summary>

Live execution and replay run the same pure reducer ([ADR 0024](../adr/0024-replay-and-live-share-one-evidence-reducer.md)). Replaying a trail calls no external tools or plugins and verifies every fact against the rules pinned when the work opened. Editing or dropping a fact causes `telar replay` to fail.

</details>

## Case

A **case** is one piece of work with one outcome, such as a change or a plan. Its state follows from its [trail](#trail) alone.

A closed case stays closed. More work opens a new case that follows it. Cancelling a case cancels all of its child cases, because no child outlives its parent.

## Protocol

A **protocol** is the kind of a [case](#case): its states, its starting state, its final states, and the transitions between them.

At most one transition moves a case at a time. Parallel work runs as child cases rather than concurrent states inside one case.

## Step

A **step** is a move from one state to another inside a [protocol](#protocol).

A step moves a [case](#case) only when its declared requirements hold. When it moves, `telar` records the transition and its updates as facts on the [trail](#trail) in one atomic batch.

```ts
import {
  answer,
  compile,
  contract,
  defineClass,
  installation,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const reviewer = role("reviewer", { view: "all" });
const ops = defineClass("ops", { authorized: [reviewer] });
const approval = contract("approval", { approved: t.boolean() });

const review = protocol("review", {
  data: { title: t.string({ nonEmpty: true }) },
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("finish", {
      from: "open",
      to: "done",
      needs: [answer(reviewer, approval)],
    }),
  ],
});

export const spec = compile(
  installation({
    name: "demo",
    roles: [reviewer],
    classes: [ops],
    root: review,
    protocols: [review],
    roster: { seating: {}, caps: {}, grants: {} },
  }),
);
```

## What this unlocks

With a [protocol](#protocol) and its [steps](#step) in place, the next step is declaring typed data, participants, gates, side effects, and loop limits in [02. Protocols and needs](02-protocols-and-needs.md).

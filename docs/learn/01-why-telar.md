# 01. Why telar

Work involving multiple participants and outside conditions breaks down when its rules live only in prompts, chat logs, or ad-hoc scripts. State drifts from what actually happened, skipped gates go unnoticed, and no one can prove why a decision took place.

`telar` solves this by separating a generic engine from your team's rules. You declare states and valid transitions as data, and `telar` records every move in one append-only log. Any transition that violates the declared rules is refused before it enters the log.

## Installation

An **installation** is one system specified for `telar`. It declares its rules and structure as data.

`telar` itself knows only engine concepts. Domain structures such as a release pipeline, a review desk, or a guild live inside an installation rather than in `telar`.

## Trail

The **trail** is the append-only record of everything that happened, stored in one SQLite file. It is the only state.

`telar` never updates a mutable status row in place. Current state always comes from replaying the trail from the first entry.

<details>
<summary>Aside: deterministic replay</summary>

Live execution and replay run the same pure reducer ([ADR 0024](../adr/0024-replay-and-live-share-one-evidence-reducer.md)). Replaying a trail calls no external tools or plugins. [`telar replay`](../reference/cli.md#telar-replay) validates the available batches against the rules recorded in the trail and refuses inconsistencies it detects, such as invalid sequences, split or incomplete batches, hash mismatches, or transitions that violate those rules. Because replay checks only the entries present in the file, it does not certify that later batches are present or detect every missing or edited fact (for example, a cleanly truncated tail).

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
import { protocol, step } from "telar/spec";

export const review = protocol("review", {
  data: {},
  states: ["open", "in-review", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("start", { from: "open", to: "in-review" }),
    step("finish", { from: "in-review", to: "done" }),
  ],
});
```

## What this unlocks

With a [protocol](#protocol) and its [steps](#step) in place, the next step is declaring typed data, participants, gates, side effects, and loop limits in [02. Protocols and needs](02-protocols-and-needs.md).

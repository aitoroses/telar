# 06. Standard patterns

Many [installations](01-why-telar.md#installation) repeat the same coordination shapes: fixed review outcomes, blind peer reviews, tiered confidence ladders, structured decision requests for people, multi-item plans, and isolated Git worktrees. Writing each one from scratch duplicates boilerplate.

`telar/std` ships reusable patterns built exclusively on `telar/spec` ([ADR 0012](../adr/0012-std-is-user-land-and-that-is-checked.md)). None of these patterns are privileged engine concepts. An installation may adopt them as shipped, customize them, or replace them.

## Verdict

A **verdict** is an [answer](02-protocols-and-needs.md#answer) chosen from a fixed set of outcomes, such as keep, change, or rethink.

In `telar/std`, verdictContract builds a tagged union [contract](02-protocols-and-needs.md#contract) with one variant per outcome and optional shared fields (such as review notes).

## Reading

A **reading** is one [role](02-protocols-and-needs.md#role)'s blind evaluation of a result, modeled as a child [case](01-why-telar.md#case) whose [seat](03-roles-seats-and-views.md#seat) has a `blind` [view](03-roles-seats-and-views.md#view).

Because the reader's seat sees only its own reading case and parent case, it cannot copy sibling readings before submitting its own [verdict](#verdict). Build blind reading protocols with readingProtocol and verdictContract from `telar/std`.

```ts
import { engine, fields, role, t } from "telar/spec";
import { readingProtocol, verdictContract } from "telar/std";

const reviewer = role("reviewer", { view: "lineage" });
const reviewVerdict = verdictContract("review-verdict", ["Ready", "Reopen"], {
  notes: t.string({ nonEmpty: true }),
});
const readingData = fields({
  head: t.string({ nonEmpty: true }),
  notes: engine(t.optional(t.string({ nonEmpty: true }))),
});

export const blindReading = readingProtocol({
  name: "reading",
  data: readingData,
  finalStates: ["ready", "reopen"],
  readers: [
    {
      role: reviewer,
      answerShape: reviewVerdict,
      recordFields: [readingData.notes],
      verdictToState: { Ready: "ready", Reopen: "reopen" },
    },
  ],
});
```

## Judgment

A **judgment** answers a closed question across a **ladder** of seats, starting with the cheapest rung and escalating only when confidence falls below that rung's threshold.

In `telar/std`, pair [`choiceKind`](../reference/std.md#choicekind), [`ladder`](../reference/std.md#ladder), and [`judgmentProtocol`](../reference/std.md#judgmentprotocol) to build a judgment protocol evaluated by the standard ladder [evaluator](04-world-and-powers.md#evaluator). Each answer is recorded as a fact with its option, probability, rung, and question version. [`judgmentOverrideProtocol`](../reference/std.md#judgmentoverrideprotocol) builds a predecessor-linked override protocol (`<question>-override`) that routes a settled judgment to higher rungs; the installation explicitly opens an override case (for example via [`openChild`](../reference/spec-core.md#openchild) passing `judgment`) whenever a higher rung overrides the settled option, and the [`judgment-accuracy`](../reference/queries.md#judgment-accuracy) [query](05-versions-and-queries.md#query) measures each rung's confirmed accuracy over the [trail](01-why-telar.md#trail).

```ts
import { answer, childrenEnded, contract, fields, fromAnswer, openChild, protocol, role, step, t } from "telar/spec";
import { choiceKind, judgmentOverrideProtocol, judgmentProtocol, ladder, withRungLabels } from "telar/std";

const classifier = withRungLabels(role("classifier", { view: "lineage" }), ["fast"]);
const owner = withRungLabels(role("owner", { view: "all" }), ["final"]);
const policy = ladder([{ role: classifier, label: "fast", threshold: 0.85 }], {
  role: owner,
  label: "final",
});

export const splitJudgment = judgmentProtocol({
  question: "split-change",
  questionVersion: "1",
  input: t.struct({ summary: t.string({ nonEmpty: true }) }),
  kind: choiceKind({ options: ["one", "split"] }),
  ...policy,
});

export const splitOverride = judgmentOverrideProtocol({
  question: "split-change",
  outcomes: ["one", "split"],
  rungs: policy.rungs,
});
if (splitOverride === undefined) throw new Error("expected at least two rungs");

const dispute = contract("dispute-split", { judgment: t.string({ nonEmpty: true }) });
const reviewData = fields({ summary: t.string({ nonEmpty: true }) });

export const splitReview = protocol("split-review", {
  data: reviewData,
  states: ["settled", "overriding", "done"],
  start: "settled",
  final: ["done"],
  steps: [
    step("open-override", {
      from: "settled",
      to: "overriding",
      needs: [answer(owner, dispute)],
      then: [openChild(splitOverride, { for: owner, data: { judgment: fromAnswer("judgment") } })],
    }),
    step("finish-override", {
      from: "overriding",
      to: "done",
      needs: [childrenEnded({ protocol: splitOverride, allowEmpty: false })],
    }),
  ],
});
```

## Brief

A **brief** is a structured decision request written for a person.

The standard brief [contract](02-protocols-and-needs.md#contract) (stdBrief in `telar/std`) is validated by `telar.std/brief/2`. It keeps plain-prose fields (`headline`, `context`, `ask`, `options`, `recommendation`, `urgency`) free of raw identifiers and isolates every [ref](02-protocols-and-needs.md#ref) inside the typed `evidence` array.

## Plan

A **plan** is a parent [protocol](01-why-telar.md#protocol) that moves from `planning` to `running` once a planner approves it, then closes only after at least one child item [case](01-why-telar.md#case) exists and every child item case has ended. Because planProtocol requires at least one item (`allowEmpty: false`), an approved plan with no item cases stays `running`.

```ts
import { answer, protocol, protocolRef, role, step, t } from "telar/spec";
import { planProtocol, stdBrief } from "telar/std";

const planner = role("planner", { view: "all" });
const ticket = protocolRef("ticket");

export const releasePlan = planProtocol({
  name: "release-plan",
  planner,
  itemProtocol: ticket,
});

export const escalation = protocol("escalation", {
  data: { summary: t.string({ nonEmpty: true }) },
  states: ["open", "briefed"],
  start: "open",
  final: ["briefed"],
  steps: [step("brief", { from: "open", to: "briefed", needs: [answer(planner, stdBrief)] })],
});
```

## Git workspace

`telar`'s engine knows nothing about Git ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)). Instead, [`gitWorkspace`](../reference/git-workspace.md#gitworkspace) from `telar/std` runs in user land over the `process` and `files` [powers](04-world-and-powers.md#powers-and-grants) inside [granted roots](05-versions-and-queries.md#granted-root).

It keeps one shared bare repository per repo id, serializes `git fetch` with a per-repo ref lock, and prepares or removes an isolated worktree per [seat](03-roles-seats-and-views.md#seat) inside a [runner](04-world-and-powers.md#runner).

```ts
import type { WorldPowers } from "telar/spec";
import { gitWorkspace } from "telar/std";

export function prepareSeatRepo(powers: WorldPowers, seatId: string) {
  const reposRoot = powers.roots["repos"];
  const workspacesRoot = powers.roots["workspaces"];
  if (reposRoot === undefined || workspacesRoot === undefined) {
    throw new Error("repos and workspaces roots must be granted");
  }
  const ws = gitWorkspace(powers, { repos: reposRoot, workspaces: workspacesRoot });
  return ws.prepare({
    seat: seatId,
    branch: `seat/${seatId}`,
    repos: [{ id: "app", url: "https://github.com/acme/app.git", base: "main" }],
  });
}
```

## What this unlocks

You have completed the learning path. Put these concepts to work with the [Quick starts](../README.md#quick-starts), step through task-focused [Guides](../README.md#guides), or look up exact contracts in the [Reference](../README.md#reference).

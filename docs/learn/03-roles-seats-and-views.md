# 03. Roles, seats, and views

A [protocol](01-why-telar.md#protocol) names [roles](02-protocols-and-needs.md#role) and [answers](02-protocols-and-needs.md#answer), but running work live raises four problems: proving who may speak for a role, knowing what it owes right now, limiting what a participant sees of the [trail](01-why-telar.md#trail), and delivering text that requires receipt or filtering.

## Seat

A **seat** is a credential to answer for a [role](02-protocols-and-needs.md#role) on a [case](01-why-telar.md#case), a scope, or the whole [installation](01-why-telar.md#installation).

Whoever holds the seat answers: a person, an agent, or a program. `telar` does not tell them apart. Authority comes strictly from the seat, never from fields inside an [answer](02-protocols-and-needs.md#answer) payload ([ADR 0022](../adr/0022-authority-comes-from-the-seat-never-from-the-payload.md)).

<details>
<summary>Aside: seat labels as authority (ADR 0029)</summary>

A role can declare `seatLabels` mapping a key to allowed string values ([ADR 0029](../adr/0029-a-seat-label-is-a-source-of-authority.md)). Binding a seat attaches a label value in `seat-bound`, and an [`answer`](../reference/spec-core.md#answer) need can require `seatLabel: { key, values }`. Seats without a matching label cannot satisfy that answer need (`WRONG_SEAT_LABEL`).

</details>

## Debt

A **debt** is what a [role](02-protocols-and-needs.md#role) owes now on a [case](01-why-telar.md#case), together with the [contract](02-protocols-and-needs.md#contract) shape of the [answer](02-protocols-and-needs.md#answer).

`telar` computes debts from the case's current state and outgoing [steps](01-why-telar.md#step) ([ADR 0034](../adr/0034-a-debt-is-a-step-its-seat-can-pay-now.md)). A step whose other [needs](02-protocols-and-needs.md#need) are unmet does not appear as a payable debt, and a [seat](#seat) sees only the debts it is eligible to pay.

## Wait

A [seat](#seat) that holds an open waiting state [debt](#debt) on a [case](01-why-telar.md#case) can declare with [`telar wait`](../reference/cli.md#telar-wait) that the case is waiting on one or more open cases or observed [checks](02-protocols-and-needs.md#check) ([ADR 0068](../adr/0068-telar-wait-and-telar-withdraw-amend-the-verb-set.md)).

- Recording a wait writes `case-wait-recorded` and pauses the waiting flag on the case's state debts while exposing the awaited cases and checks to the host and explorer.
- `telar` rejects empty or duplicate targets, non-open cases, non-observed or already-passed checks, and any cycle across active waits, [`casesEnded`](../reference/spec-core.md#casesended), or `parent` needs (`WAIT_CYCLE`).
- Only the seat that recorded the active wait may replace it (emitting `case-wait-cleared` with `cause: "replaced"` followed by `case-wait-recorded`).
- Steps remain answerable while a wait is active, and active waits survive spec moves whenever their targets remain valid under the new spec. When every target settles, or when a step, bound-limit hit, or spec move invalidating a wait target occurs on the case, the engine clears the wait automatically in the same batch (`case-wait-cleared` with `cause: "settled"`, `"step-taken"`, `"bound-limit"`, or `"spec-moved"`, [ADR 0069](../adr/0069-active-waits-survive-spec-moves-and-record-true-clear-causes.md)).

## View

A **view** is what a [seat](#seat) sees of the [trail](01-why-telar.md#trail). Declare each [role](02-protocols-and-needs.md#role) and its default view with [`role`](../reference/spec-core.md#role), and override it per [protocol](01-why-telar.md#protocol) with [`roleView`](../reference/spec-core.md#roleview) ([ADR 0014](../adr/0014-a-seats-view-is-declared-by-the-installation.md)):

- `all`: sees every case in the trail.
- `lineage`: sees its anchored case, ancestors, and descendants.
- `blind`: sees only its own case and that case's parent.

<details>
<summary>Aside: blind-view admission rules (ADR 0033)</summary>

On a case whose effective view for a role is `blind` (from `roleViews` or the role default), only a seat with a `case` binding to that exact case is eligible to see debts, answer, authorize, or act on it ([ADR 0033](../adr/0033-a-blind-view-admits-only-a-seat-bound-to-that-case.md)). A seat bound to `all` or a scope cannot answer a blind case.

</details>

```ts
import { answer, contract, protocol, role, roleView, step, t } from "telar/spec";

const reviewer = role("reviewer", {
  view: "lineage",
  seatLabels: { tier: ["fast", "deep"] },
});
const verdict = contract("verdict", { ok: t.boolean() });

export const blindCheck = protocol("blind-check", {
  data: { target: t.string({ nonEmpty: true }) },
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  roleViews: [roleView(reviewer, "blind")],
  steps: [
    step("judge", {
      from: "open",
      to: "done",
      needs: [answer(reviewer, verdict, { seatLabel: { key: "tier", values: ["deep"] } })],
    }),
  ],
});
```

## Message

A **message** is a fact of the [trail](01-why-telar.md#trail) addressed to a [role](02-protocols-and-needs.md#role) on a [case](01-why-telar.md#case). Messages carry a typed payload [contract](02-protocols-and-needs.md#contract) and a [`guide`](../reference/spec-core.md#guide) template that renders the text. Messages are what travel between seats and across installations.

## Acknowledgment

An **acknowledgment** is a receipt obligation declared on a [message](#message) with [`ack`](../reference/spec-core.md#ack):

- `ack.none()`: no receipt is owed.
- `ack.read({ within, onMiss })`: the target [seat](#seat) must mark the message read at or before the deadline.
- `ack.answer({ shape, within, onMiss })`: opens a message [debt](#debt) payable by the target role at or before the deadline. The receipt outlives the case if the case closes first ([ADR 0031](../adr/0031-an-ack-is-a-debt-on-a-message-and-a-miss-is-judged-on-the-clock.md)).

Deadlines are judged on the batch clock, and a receipt arriving at or before the deadline meets the obligation. A miss triggers only strictly after the deadline (`deadline < at`), recording `ack-missed` and running the single `onMiss` action for that missed attempt (such as [`redeliver()`](../reference/spec-core.md#redeliver) or [`openOnMiss`](../reference/spec-core.md#openonmiss)), advancing through `onMiss` one action per miss.

## Send hook

A **send hook** (`hooks.send`) is an optional installation gate over rendered text before delivery of a [message](#message) to a [seat](#seat) or before draft handling on [`telar answer`](../reference/cli.md#telar-answer) ([ADR 0030](../adr/0030-message-delivery-is-a-fact-gated-by-a-send-hook.md)).

Parse hook input with [`decodeSendHookArgs`](../reference/spec-core.md#decodesendhookargs) and return a [`SendVerdict`](../reference/spec-wire-types.md#sendverdict) (`{ allow: true }` or `{ allow: false, reason }`):

- **Message delivery** (`subject._tag === "Message"`): each hook call records `extension-observed` followed by `message-delivered` or `message-withheld` on the [trail](01-why-telar.md#trail). Message inputs carry `subject.origin` (`_tag: "Step"` for step-emitted messages, `_tag: "Seat"` for direct sends, [ADR 0032](../adr/0032-a-send-hook-sees-where-a-message-came-from.md)), so a hook can require a message kind to pass through a declared [step](01-why-telar.md#step).
- **Draft gate** (`subject._tag === "Draft"`): [`telar answer`](../reference/cli.md#telar-answer) runs the same hook before printing a draft, checking with `--dry-run`, or accepting a submitted answer file, refusing with `SEND_DENIED` when the hook denies. Printing a draft and `--dry-run` open the trail read-only, and draft gate calls do not write `extension-observed` or delivery facts.

```ts
import {
  ack,
  contract,
  decodeSendHookArgs,
  guide,
  message,
  msg,
  openOnMiss,
  protocolRef,
  redeliver,
  role,
  t,
  type SendVerdict,
} from "telar/spec";

const lead = role("lead", { view: "all" });
const missedAck = protocolRef("missed-ack");
const noticePayload = contract("notice-payload", {
  summary: t.string({ nonEmpty: true }),
});

export const notice = message("notice", {
  payload: noticePayload,
  template: (p) => guide`Notice: ${p.summary}`,
  ack: ack.read({
    within: 3_600_000,
    onMiss: [
      redeliver(),
      openOnMiss(missedAck, {
        for: lead,
        data: { message: msg.id, messageKind: msg.kind, toRole: msg.toRole },
      }),
    ],
  }),
});

export function checkSend(rawArgs: unknown): SendVerdict {
  const input = decodeSendHookArgs(rawArgs);
  if (input.subject._tag === "Message" && input.subject.origin?._tag !== "Step") {
    return { allow: false, reason: "messages must be emitted by a protocol step" };
  }
  return { allow: true };
}
```

## What this unlocks

You now hold the core model of cases, protocols, needs, seats, views, and messages. Next, [04. World and powers](04-world-and-powers.md) explains how an installation reads and changes the outside world under grants.

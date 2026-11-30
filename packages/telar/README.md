# `telar/spec`

Typed who-does-what authoring library compiling directly to `telar.spec/1` JSON. Zero runtime dependencies, zero `node:*` imports (runs in QuickJS and Node), type-checked by `tsrs`.

> Note for repositories using `oxlint` with `unicorn`: disable `"unicorn/no-thenable": "off"` so steps can write `then: [...]` without `[THEN]` shims (`then` is an array of effects, not a Promise).

## One example per construct

### 1. Type language (`t`) and named `contract`

```ts
import { contract, t, type Infer } from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const optionId = t.string({ nonEmpty: true, brand: "OptionId", audience: "agent" });

const option = contract("brief-option", {
  id: optionId,
  label: t.string({ nonEmpty: true, maxLength: 40, audience: "person" }),
  note: t.optional(nonEmpty),
});

// Passing a Contract inside another schema emits { kind: "ref", schema: "brief-option" }
// and registers "brief-option" in spec.schemas automatically.
const brief = contract(
  "std-brief",
  {
    headline: t.string({ nonEmpty: true, maxLength: 80, audience: "person" }),
    options: t.array(option, { nonEmpty: true }),
    urgency: t.enum(["low", "normal", "blocking"]),
  },
  { validator: "telar.std/brief/2", description: "Structured brief" },
);

type Brief = Infer<typeof brief>;
```

Tagged structs and unions (`t.tagged`, `t.union`, `t.unionOf`):

```ts
const approveSpend = contract(
  "approve-spend-op",
  t.tagged("ApproveSpend", {
    budgetRef: nonEmpty,
    maxUsd: t.number({ exclusiveMin: 0 }),
  }),
);

const removeContract = contract(
  "remove-contract-op",
  t.tagged("RemoveContract", { contractRef: nonEmpty }),
);

// Flattens tagged structs and sub-unions into one tagged union on _tag
const pendingOp = contract("pending-op", t.unionOf([approveSpend, removeContract]));

// Direct tagged union
const answerShape = contract(
  "reply-shape",
  t.union({
    Reply: { text: nonEmpty },
    Close: { reason: nonEmpty },
  }),
);
```

### 2. Roles (`role`) and per-protocol view overrides (`roleView`)

```ts
import { role, roleView } from "telar/spec";

const user = role("user", { view: "all" });
const lead = role("lead", { view: "lineage" });
const reviewer = role("reviewer", { view: "blind", seatLabels: { rung: ["cheap", "strong"] } });

// On a protocol:
// roleViews: [roleView(lead, "lineage", { includePredecessor: true })]
```

### 3. Classes (`defineClass`)

```ts
import { defineClass } from "telar/spec";

const decideAsUser = defineClass("decide-as-user", {
  authorized: [user],
  delegatedWhenAway: [{ role: lead, for: user }],
});
const irreversible = defineClass("irreversible", {
  authorized: [user],
  admitsImpossible: true,
});
```

### 4. World effects (`check`, `action`)

```ts
import { action, check } from "telar/spec";

const repoHead = contract("repo-head", { repo: nonEmpty, head: nonEmpty });
const empty = contract("empty", {});

const ciGreen = check("ci.green", { input: repoHead });
const ladderPolicy = check("clarity.policy", {
  input: repoHead,
  evaluator: "telar.std/ladder/1",
});

const publish = action("train.publish", {
  input: repoHead,
  output: empty,
  class: irreversible,
  reversible: false,
});
```

### 5. Case fields (`fields`, `engine`, `field`) and value refs (`fromAnswer`, `seat`, `cause`, `literal`)

```ts
import { cause, engine, field, fields, fromAnswer, literal, seat } from "telar/spec";

const caseData = fields({
  area: nonEmpty,
  notes: t.array(nonEmpty),
  previousCase: t.optional(nonEmpty),
  pendingOp: engine(t.optional(pendingOp)),
  decisions: engine(t.array(nonEmpty), { default: [] }),
  maxReopens: engine.byField(t.int({ min: 1 }), {
    field: "area",
    values: { alpha: 1 },
    default: 2,
  }),
  priorSummary: engine.fromPredecessor(nonEmpty, "summary"),
  inputDigest: engine.digestOf(nonEmpty, "area"),
});

// Standalone field handle when not using fields():
const version = field<string>("version");

// Value refs: caseData.area ($field), fromAnswer("text") ($answer), seat.id, seat.role, cause.fact, literal(...)
// Plain JSON primitives and arrays auto-lift to $literal.
```

### 6. Guides (`guide`) and messages (`message`, `ack`, `redeliver`, `openOnMiss`, `msg`)

```ts
import { ack, guide, message, msg, openOnMiss, protocolRef, redeliver } from "telar/spec";

const missedAck = protocolRef("missed-ack");
const askPayload = contract("ask-payload", { brief });

const askBrief = message("ask-brief", {
  payload: askPayload,
  template: (p) => guide`${p.brief}`,
  ack: ack.read({
    within: 4 * 3_600_000,
    onMiss: [
      redeliver(),
      openOnMiss(missedAck, {
        for: lead,
        data: { message: msg.id, messageKind: msg.kind, toRole: msg.toRole },
      }),
    ],
  }),
});
```

### 7. Bounds (`bound`)

```ts
import { bound } from "telar/spec";

// Inline bound on a single step:
const inline = bound({ max: 2, onLimit: lead });

// Named shared bound across multiple steps (auto-registered on protocol.bounds):
const exchanges = bound("exchanges", {
  max: 50,
  byField: { field: caseData.area, values: { alpha: 2 } },
  onLimit: lead,
});
```

### 8. Needs and effects

```ts
import {
  answer,
  anyOf,
  append,
  authorize,
  boundReached,
  childrenEnded,
  childrenEndedIn,
  childrenIn,
  emit,
  openChild,
  received,
  set,
} from "telar/spec";

// Needs:
answer(lead, answerShape, ["Reply"]);
answer(reviewer, answerShape, {
  variants: ["Reply"],
  seatLabel: { key: "rung", values: ["cheap"] },
});
authorize(irreversible);
authorize.fromField(caseData.area, [decideAsUser, irreversible]);
ciGreen({ repo: caseData.area, head: fromAnswer("head") });
childrenEnded({ allowEmpty: true });
childrenIn(missedAck, "open", { allowEmpty: false });
childrenEndedIn(missedAck, "closed", {
  where: { childField: "subject", parentField: caseData.area },
  allowEmpty: false,
});
received(askBrief, { from: lead });
boundReached("reopen");
anyOf(answer(lead, answerShape, ["Reply"]), answer(user, answerShape, ["Close"]));

// Effects:
set(caseData.pendingOp, fromAnswer("operation"));
append(caseData.notes, fromAnswer("text"));
openChild(missedAck, { for: lead, seatScopeFrom: "area", data: { area: caseData.area } });
emit(askBrief, { to: user, payload: { brief: caseData.area } });
publish({ repo: caseData.area, head: fromAnswer("head") });
```

### 9. Steps, protocols, installation, and compilation

```ts
import { compile, installation, protocol, step } from "telar/spec";

const work = protocol("work", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: caseData,
  steps: [
    step("finish", {
      from: "open",
      to: "done",
      needs: [answer(lead, answerShape, ["Close"])],
    }),
  ],
});

const spec = compile(
  installation({
    name: "demo",
    governedBy: irreversible,
    roles: [user, lead, reviewer],
    classes: [decideAsUser, irreversible],
    root: work,
    protocols: [work],
    roster: { seating: {}, caps: {}, grants: {} },
  }),
);
```

## Porting from guild's old spec compiler

| Old guild construct                                                 | Replacement in `telar/spec`                                                                                         |
| ------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| `Schema.*` + `lowerEffectSchema` + `refs` map                       | `t.*` + `contract(name, ...)` (auto-collected refs)                                                                 |
| `ProtocolFieldTable` + `compileProtocolFieldTable`                  | `fields({ callerField: ..., managed: engine(...) })`                                                                |
| `B.stepDecl` / `stp(...)`                                           | `step(name, { from, to, needs, then, bound })`                                                                      |
| `B.protocolDecl`                                                    | `protocol(name, { states, start, final, data, steps })`                                                             |
| `B.answerNeed`                                                      | `answer(roleOrRoles, contract, variantsOrOpts)`                                                                     |
| `B.authNeed` / `B.authFromFieldNeed`                                | `authorize(cls)` / `authorize.fromField(fieldRef, classes)`                                                         |
| `B.childrenEndedNeed` / `B.childrenEndedInNeed`                     | `childrenEnded(...)` / `childrenEndedIn(proto, state, ...)`                                                         |
| `setAns` / `setVal` / `record-data`                                 | `set(fieldRef, value)` / `append(fieldRef, item)`                                                                   |
| `openChild(...)` / `open-child`                                     | `openChild(proto, { for, seatScopeFrom?, data })`                                                                   |
| `emit-message`                                                      | `emit(messageKind, { to, payload })`                                                                                |
| `B.boundRef` + `bounds: { ... }`                                    | `const b = bound("name", ...)` passed to `bound: b`                                                                 |
| `defineMessageKind` + `B.messageDecl` + `B.lowerAckDecl`            | `message(name, { payload, template: (p) => guide\`...\`, ack })`                                                    |
| `defineSpec` + `compileSpec` + `validateSpecAgainstPublishedSchema` | `compile(installation(...))` + `telar` admission                                                                    |
| `judgment.ts` + `question.ts` + `policy.ts` + `override.ts`         | `telar/std`: `judgmentProtocol`, `choiceKind`, `customKind`, `ladder`, `judgmentOverrideProtocol`, `withRungLabels` |
| `brief.ts` + `refs.ts`                                              | `telar/std`: `stdBrief`, `typedRef`, `briefOption`, `briefRecommendation`, `personText`, `engineeringText`          |
| `ack.ts` + `missed-ack.ts`                                          | `telar/std`: `HOUR_MS`, `defaultMissPolicy`, `missedAckAnswer`, `missedAckProtocol`                                 |
| `compare.ts`                                                        | `telar/std`: `compareNumber`, `compareBool`, `compareString`, `stdCompareChecks`                                    |
| `reading.ts`                                                        | `telar/std`: `verdictContract`, `readingProtocol`                                                                   |

## `telar/std` (user-land std protocols and shapes)

Built strictly on `telar/spec`'s public API (ADR 0012):

```ts
import {
  HOUR_MS,
  choiceKind,
  defaultMissPolicy,
  judgmentOverrideProtocol,
  judgmentProtocol,
  ladder,
  missedAckProtocol,
  planProtocol,
  readingProtocol,
  stdBrief,
  verdictContract,
  withRungLabels,
} from "telar/std";
```

- **Judgment + override:** `const policy = ladder([{ role: reviewer, label: "cheap", threshold: 0.9 }], { role: architect, label: "strong" }); const j = judgmentProtocol({ question: "clarity", input: stdBrief, kind: choiceKind({ options: ["yes", "missing"] }), ...policy }); const ov = judgmentOverrideProtocol({ question: "clarity", outcomes: j.outcomes, rungs: policy.rungs });`
- **Brief + ack:** `stdBrief`, `typedRef`, `defaultMissPolicy(missedAck, chiefOfStaff)`, `missedAckProtocol({ responsible: chiefOfStaff })`.
- **Blind reading + verdict:** `const v = verdictContract("shape-reading", ["Ready", "Reopen"], { summary: nonEmpty }); readingProtocol({ name: "reading", data, finalStates: ["ready", "reopen"], readers: [...] })`.
- **Plan:** `planProtocol({ name: "plan", planner: lead, itemProtocol: ticket })`.

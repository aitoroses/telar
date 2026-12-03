# `telar/spec`

Typed who-does-what authoring library compiling directly to `telar.spec/1` JSON. Zero runtime dependencies, zero `node:*` imports (runs in QuickJS and Node), type-checked by `tsrs`.

The npm package is `@aitoroses/telar`. Install it under the name `telar`, at the version of your `telar` binary, so every `telar/*` import resolves:

```sh
pnpm add -D telar@npm:@aitoroses/telar@<version>
```

> Note for repositories using `oxlint` with `unicorn`: disable `"unicorn/no-thenable": "off"` so steps can write `then: [...]` without `[THEN]` shims (`then` is an array of effects, not a Promise).

## Documentation

Canonical documentation lives in [docs/README.md](../../docs/README.md):

- `telar/spec`: [Spec core](../../docs/reference/spec-core.md), [Spec schema and values](../../docs/reference/spec-schema.md), [Spec types](../../docs/reference/spec-types.md), [Spec wire types](../../docs/reference/spec-wire-types.md)
- `telar/std`: [Standard library values](../../docs/reference/std.md), [Standard library types](../../docs/reference/std-types.md)
- `telar/scenario`: [Scenario values](../../docs/reference/scenario.md), [Scenario types](../../docs/reference/scenario-types.md)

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

### 4. World effects (`check`, `defineAction`)

```ts
import { check, defineAction } from "telar/spec";

const repoHead = contract("repo-head", { repo: nonEmpty, head: nonEmpty });
const empty = contract("empty", {});

const ciGreen = check("ci.green", { input: repoHead });
const ladderPolicy = check("clarity.policy", {
  input: repoHead,
  evaluator: "telar.std/ladder/1",
});

const publish = defineAction({
  id: "releases/action/publish/1",
  input: repoHead,
  output: empty,
  class: irreversible,
  reversible: false,
  run: () => ({}),
});
```

An action is its step handle and its implementation: `run(input, powers)` returns the declared `output`, or throws `ActionError(code, message)`. List it in `defineInstallation({ actions })`, with any std action from `stdActions` (`telar/std`) a step calls. See [docs/reference/actions.md](../../docs/reference/actions.md).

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

`casesEnded({ field })` holds when every case id in the named `t.array(caseRef)` data field has ended (closed or cancelled), the same terms as `childrenEnded`. The cases need not be children. An empty array holds. An unset optional field does not hold, and an id that names no case never holds, so a typo keeps the step waiting and the case shows as waiting on other cases, not on a seat. Admission refuses with `CASES_ENDED_FIELD_NOT_CASE_REFS` at `<step>.needs[i].field` when the field is absent from the protocol's data or is not an array of `caseRef` (strings branded `CaseRef`).

```ts
import {
  answer,
  anyOf,
  append,
  authorize,
  boundReached,
  casesEnded,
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
casesEnded({ field: caseData.after });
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
    roles: [user, lead, reviewer],
    classes: [decideAsUser, irreversible],
    root: work,
    protocols: [work],
    roster: { seating: {}, caps: {}, grants: {} },
  }),
);
```

### 10. Installation points (`defineInstallation`)

`defineInstallation` builds the module that `telar.config.ts` imports. Export the installation under its own name, quoted when the name has a hyphen: `export { desk as "acme-desk" };`. telar calls it at four points, each with `{ config }`, where `config` is the configuration after the installation's `config` function:

| Point           | Field   | Called by                     | Answers                                                                                                                                                                                             |
| --------------- | ------- | ----------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `install:admit` | `admit` | `telar check`, `telar test`   | `AdmissionProblem[]` (`{ path, message, fix }`); any problem refuses the configuration                                                                                                              |
| `install:spec`  | `spec`  | `telar check`, `telar host`   | the compiled `telar.spec/1` for this configuration                                                                                                                                                  |
| `install:pack`  | `pack`  | `telar check`                 | `telar.scenario/1[]` run on a fake world after admission                                                                                                                                            |
| `install:test`  | `test`  | `telar test`, `telar explore` | `Iterable<InstallationTest>`: `{ scenario, proofs? }`, each proof `{ query, args?, rows }`; accepts `{ config, stream: true }` then `{ next: true }` to stream one `{ done, test? }` reply per call |

`pack` and `test` both hold scenarios. `install:pack` runs in `telar check` against the team's own configuration, so it proves that this configuration works. `install:test` holds the author's scenarios and trail proofs for `telar test` and `telar explore`: `test` may return an array or a generator (`Iterable<InstallationTest>`), and `telar` pulls scenarios one at a time with `{ config, stream: true }` followed by `{ next: true }` until `{ done: true }`, falling back to a single array reply when neither `stream` nor `next` is set. Each proof runs a declared query with its `args` on the scenario's trail, and its decoded rows must equal `rows`. Other names in `fills` answer the scenario extension points the spec declares.

A computed check that the installation decides names an evaluator declared with `defineEvaluator({ id: "<installation>/evaluator/<name>/<v>", evaluate })` and listed in `defineInstallation({ evaluators })`. A raw `check:` fill is refused. See [docs/reference/evaluators.md](../../docs/reference/evaluators.md).

A send hook (`hooks.send`) fill reads its args with `decodeSendHookArgs` and returns a `SendVerdict` (`{ allow: true }` or `{ allow: false, reason }`). Both decoders throw `PluginCallError` naming the bad field, so `call` answers with an error frame:

```ts
fills: {
  "hook:acme.send": (args) => {
    const input = decodeSendHookArgs(args);
    return input.toRole === "lead" ? { allow: true } : { allow: false, reason: "leads only" };
  },
},
```

### 11. Building the installation module (`telar/build`, `telar-module`)

telar loads one ES module that imports only `telar/spec`, `telar/std` and `telar/scenario`. `telar-module <entry> [--out <file>]` bundles your entry with rolldown (an optional peer dependency: install `rolldown` beside `telar` to use it) into that module, keeps the three SDK specifiers external, and drops code your exports never reach (Node imports included). `buildModule(entry)` from `telar/build` does the same and returns the module text. Its first line stamps the SDK that made it, `// telar-sdk @aitoroses/telar@<version>`. Then `telar build <module.mjs> <types.d.mts>` refuses a module whose stamp is missing or names another version (`BUILD_SDK`), refuses any other import, and packs the module and your declarations into `<name>.telar.json`:

```sh
telar-module installation.ts --out installation.mjs
telar build installation.mjs installation.d.mts --out dist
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

## `telar/scenario` (executable scenarios on `telar/spec`, ADR 0016)

One typed builder compiling to `telar.scenario/1` JSON (zero runtime deps, zero `node:*` imports). Accepts `telar/spec` handles (`Installation`, `Protocol`, `Role`, `MessageKind`, `Check`, `Contract`) or raw wire strings, checks symbolic `$alias` declarations and references at compile time (`tsrs`) and at `.build()`, and runs with unconditional trail replay through the `telar` binary.

### One example per construct

```ts
import {
  absent,
  bindCase,
  bindMessage,
  bindSeatRef,
  checkGateHappyPath,
  contains,
  refusalPreservesState,
  scenario,
  stepById,
  stepIdOf,
} from "telar/scenario";

const sc = scenario({
  id: "demo/release-flow",
  title: "typed scenario with inputs, bindings, expected trail, and scoped sub-flows",
  stories: ["story-1"],
  spec: inst, // Installation, compiled TelarSpecV1, or relative path string
  world: { clockStart: "2026-01-01T00:00:00Z" },
})
  .openUnbound(
    { protocol: work, data: { title: 123 } },
    { expect: { result: { ok: false, code: "INVALID_CASE_DATA" } } },
  )
  .open(
    "$c1",
    { protocol: work, data: { title: "ship" } },
    {
      id: "open-work",
      note: "root case opens cleanly",
      expect: {
        states: { $c1: "open" },
        phases: { $c1: "open" },
        data: { $c1: { title: contains("shi"), error: absent } },
      },
    },
  )
  .bindSeat("$lead", { binding: "case", role: lead, case: "$c1" })
  .roleAvailability({ role: user, available: false, reason: "offline" })
  .answer(
    { case: "$c1", seat: "$lead", payload: { _tag: "Ask" } },
    {
      bind: {
        $child: bindCase(clarity, { parent: "$c1", index: -1 }),
        $m1: bindMessage(askBrief, { case: "$c1" }),
      },
      expect: {
        trail: {
          scope: "step",
          contains: [{ kind: "message-recorded", case: "$c1", message: "$m1" }],
        },
      },
    },
  )
  .read({ seat: "$lead", message: "$m1" })
  .clock({ advanceMs: 5000 })
  .worldEvent({ kind: "check", check: ciGreen, args: { title: "ship" }, ok: true })
  .withScope("review", { cases: { $c: "$child" }, seats: {} }, (sub) =>
    sub.bindSeat("$rev", {
      binding: "case",
      role: reviewer,
      case: "$c",
      labels: { rung: "cheap" },
    }),
  )
  .closeSeat("$lead")
  .cancel({ case: "$c1", reason: "done" })
  .build();
```

- **Templates:** `checkGateHappyPath(...)` and `refusalPreservesState(...)` produce ready-to-run `TelarScenarioV1` objects.
- **Step lookup:** `stepIdOf(step)` and `stepById(sc, "open-work")` inspect `[id:...]` annotations; `withScope("review", ...)` prefixes local aliases (`$review_rev`) and step IDs (`review/...`).
- **Additional inputs:** `.message(...)`, `.adopt({ spec: nextSpec, migration? })`, and `.extension({ kind: "ns.name", ... })`.
- **Run on the real `telar` binary:**
  - `telar test` (validates and runs the scenarios your installation returns from `test`, each with its replay)
  - `telar explore --depth <n>` (explores every world those scenarios reach)
  - `telar replay` (replays the installation's own trail)

### Porting from guild's `modules/scenarios/lib`

| Old guild construct (`modules/scenarios/lib`)                   | Replacement in `telar/scenario`                                                           |
| --------------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `scenario(...)` / `storyScenario({ stories, origin })`          | `scenario({ id, title, spec, stories?, config?, world? })` (one entry point)              |
| `scenarioId("x")` / `storyId("story-1")` / `nonNegativeInt(n)`  | plain `"x"`, `"story-1"`, `n` (validated by `telar check`)                                |
| `.open("$c1", input, expect, meta)`                             | `.open("$c1", input, { id?, note?, bind?, expect? })` (one uniform options shape)         |
| `.clock({ advanceMs }, expect, meta)` / `.clock(..., { bind })` | `.clock({ advanceMs }, { id?, note?, bind?, expect? })`                                   |
| `bindChild("clarity", "reviewer")` / raw bind objects           | `bindCase(clarity, { parent: "$c1", forRole: reviewer, index: -1 })`                      |
| `{ kind: "message", messageKind: "ask", case: "$c1" }`          | `bindMessage(ask, { case: "$c1" })`                                                       |
| `{ kind: "seat", role: "lead", scope: "core" }`                 | `bindSeatRef(lead, { scope: "core" })`                                                    |
| `{ $absent: true }` / `{ $contains: "sub" }`                    | `absent` / `contains("sub")`                                                              |
| `validateScenarioAgainstPublishedSchema` + alias validator      | Compile-time alias/handle types + `telar check` / `telar test` in Rust (single validator) |
| `checkGateHappyPath` / `refusalPreservesState` (`templates.ts`) | `checkGateHappyPath` / `refusalPreservesState` from `telar/scenario`                      |
| `stepIdOf` / `stepById` / `.withScope(...)`                     | `stepIdOf` / `stepById` / `.withScope(...)` from `telar/scenario`                         |

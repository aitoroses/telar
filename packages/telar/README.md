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
- `telar/std`: [Standard library values](../../docs/reference/std.md), [Standard library types](../../docs/reference/std-types.md), [Standard patterns](../../docs/learn/06-std-patterns.md)
- `telar/scenario`: [Scenario values](../../docs/reference/scenario.md), [Scenario types](../../docs/reference/scenario-types.md), [Scenarios](../../docs/learn/05-versions-and-queries.md#scenario)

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

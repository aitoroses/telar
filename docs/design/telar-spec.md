# Design: `telar/spec` Authoring Library

Issue: [telar#123](https://github.com/aitoroses/telar/issues/123).
Truth: 2026-11-26 grilling line 132 ("the DSL must read as who does what"), [ADR 0001](../adr/0001-the-core-is-rust-embedding-quickjs.md), [ADR 0006](../adr/0006-the-core-has-few-words-and-an-answer-has-a-declared-shape.md), [ADR 0010](../adr/0010-the-spec-is-data-with-no-expression-language.md), [ADR 0016](../adr/0016-scenarios-are-written-in-code-and-run-as-data.md), [ADR 0042](../adr/0042-a-team-writes-telar-config-ts-and-telar-locks-and-homes-the-installation.md), ADR 0044 (typed guides).
Wire target: [`telar.spec.v1.schema.json`](telar.spec.v1.schema.json) (`telar.spec/1`, profile `m1`).

## 1. Goal and Boundary

An installation author writes who does what using core words (`role`, `protocol`, `step`, `contract`, `field`, `guide`, `message`, `bound`, `defineClass`, `check`, `action`, `installation`) and compiles directly to `telar.spec/1` JSON via `compile(inst)`.

- **One type language** (`t.*` + `contract`) defines case data, answers, check inputs, action I/O, and message payloads. Static TypeScript types are derived from it (`Infer<S>`), checked by `tsrs`, with no Effect Schema lowering.
- **Zero runtime dependencies and zero `node:*` imports.** Pure ESM JavaScript plus `.d.ts` declarations, runnable inside QuickJS (`telar-js`) and Node.
- **Core vocabulary only.** No `host`, `desk`, `factory`, `lane`, `turn`, `runtime`, `human`, or `user` identifiers in the library API.
- **No `telar-core` change required.** `compile()` emits strict `telar.spec/1` JSON admitted unchanged by `telar-core`.

## 2. Package Layout

```text
packages/telar/
  package.json        name: "telar", type: "module", exports: { "./spec": ... }
  tsconfig.json       strict, erasableSyntaxOnly, checked by tsrs
  src/
    spec.ts           public surface for "telar/spec"
    types.ts          TelarSpecV1 wire types matching telar.spec.v1.schema.json
    schema.ts         t.* type language, contract(), Infer<S>, Brand<T, B>
    values.ts         field(), fields(), engine(), fromAnswer(), seat, cause, literal()
    guide.ts          guide`...` tagged template and {{field}} compiler
    pieces.ts         role(), roleView(), defineClass(), check(), defineAction(), message(), ack, bound()
    protocol.ts       step(), protocol(), protocolRef(), needs, effects
    compile.ts        installation(), compile(), SpecCompileError
  dist/               built ESM + .d.ts (packed into release tarball)
```

- Subpath `"./spec"` gives consumers `import { ... } from "telar/spec"` and reserves `"./scenario"` (T-B), `"./std"` (T-C), and `"."` (installation entry point) for later waves.
- A consumer with no `telar` checkout installs the packed tarball (`pnpm pack` / GitHub Release asset) and gets full types (`tsrs --noEmit`) and runtime compilation (`compile()`).

## 3. Public API (`telar/spec`)

### 3.1 One Type Language (`t`) and `contract`

Every schema node is a `TypeDef<T>` carrying both its `telar.spec/1` `TypeSchema` and its static TypeScript type `Infer<S>`.

```ts
export type Brand<T, B extends string> = T & { readonly [brand]: B };
export type Infer<S> = ...;

export const t = {
  string<B extends string = never>(opts?: {
    readonly brand?: B;
    readonly nonEmpty?: boolean;
    readonly maxLength?: number;
    readonly validator?: string;
    readonly description?: string;
    readonly examples?: readonly JsonValue[];
    readonly audience?: "person" | "agent";
  }): TypeDef<[B] extends [never] ? string : Brand<string, B>>;

  number<B extends string = never>(opts?: {
    readonly brand?: B;
    readonly integer?: boolean;
    readonly min?: number;
    readonly max?: number;
    readonly exclusiveMin?: number;
    readonly exclusiveMax?: number;
    readonly description?: string;
    readonly examples?: readonly JsonValue[];
    readonly audience?: "person" | "agent";
  }): TypeDef<[B] extends [never] ? number : Brand<number, B>>;

  int<B extends string = never>(opts?: Omit<NumberOpts<B>, "integer">): ...;
  boolean<B extends string = never>(opts?: BooleanOpts<B>): ...;
  literal<const V extends string | number | boolean>(value: V, opts?: SchemaAnnotations): TypeDef<V>;
  enum<const V extends string>(values: readonly [V, ...V[]], opts?: SchemaAnnotations): TypeDef<V>;
  array<S extends AnyTypeDef>(item: S, opts?: ArrayOpts): TypeDef<...>;
  struct<F extends FieldSchemaMap>(fields: F, opts?: StructOpts): StructType<F>;
  tagged<const Tag extends string, F extends FieldSchemaMap>(
    tagValue: Tag,
    fields: F,
    opts?: TaggedOpts,
  ): TaggedStructType<Tag, F>;
  union<V extends Record<string, FieldSchemaMap | AnyStructType>>(
    variants: V,
    opts?: UnionOpts,
  ): UnionType<V>;
  unionOf<M extends readonly (AnyTaggedStruct | AnyUnionType | AnyContract)[]>(
    members: M,
    opts?: UnionOpts,
  ): UnionType<...>;
  optional<S extends AnyTypeDef>(schema: S): OptionalType<S>;
  ref<T = unknown>(schema: string, opts?: SchemaAnnotations): TypeDef<T>;
};

export function contract<const Name extends string, F extends FieldSchemaMap>(
  name: Name,
  fields: F,
  opts?: StructOpts,
): Contract<Name, StructType<F>>;
export function contract<const Name extends string, S extends AnyTypeDef>(
  name: Name,
  schema: S,
): Contract<Name, S>;
```

- Passing a `Contract` anywhere a `TypeDef` is expected emits `{ kind: "ref", schema: name }` and automatically registers `schemas[name]` during `compile()`. Passing an inline `t.*` value emits it inline.
- `t.tagged("ApproveSpend", fields)` emits a struct with `_tag: literal("ApproveSpend")` when used standalone and strips `_tag` when flattened inside `t.unionOf([...])`, matching `telar.spec/1` union lowering.
- A `StructContract` exposes `.field(key)` and `.fields` for typed `FieldRef` handles. A `UnionContract` exposes its variant keys for `answer(..., variants)`.

### 3.2 Fields and Value References

```ts
export function field<T = unknown, const Name extends string = string>(name: Name): FieldRef<Name, T>;

export const engine = Object.assign(
  <S extends AnyTypeDef | AnyOptionalType>(
    schema: S,
    opts?: { readonly default?: JsonValue; readonly allowFromParentEffect?: boolean },
  ): EngineFieldDef<S> => ...,
  {
    byField<S extends AnyTypeDef>(
      schema: S,
      opts: { readonly field: string; readonly values: Readonly<Record<string, JsonValue>>; readonly default: JsonValue },
    ): EngineFieldDef<S> => ...,
    fromPredecessor<S extends AnyTypeDef>(schema: S, field: string): EngineFieldDef<S> => ...,
    digestOf<S extends AnyTypeDef>(
      schema: S,
      field: string,
      opts?: { readonly allowFromParentEffect?: boolean },
    ): EngineFieldDef<S> => ...,
  },
);

export function fields<M extends ProtocolFieldMap>(spec: M): FieldTable<M>;
```

- `fields({ ... })` is the single source of truth for a protocol's `data` schema, `openData` schema (automatically caller fields when any `engine(...)` field exists), and `engineManagedFields` policy map.
- Every key on the returned `FieldTable` is a typed `FieldRef<K, T>` (`conv.notes`, `conv.decisions`, `conv.area`), usable in `guide`, `set`, `append`, `openChild`, `emit`, `bound`, `authorize.fromField`, and `childrenEndedIn`.
- Value references for `ArgValue`:
  - `FieldRef` -> `{ $field: name }`
  - `fromAnswer<T = unknown>(name)` -> `{ $answer: name }`
  - `seat.id` -> `{ $seat: "id" }`, `seat.role` -> `{ $seat: "role" }`
  - `cause.fact` -> `{ $cause: "fact" }`
  - `literal(value)` -> `{ $literal: value }`
  - Plain JSON primitives and arrays passed where an `ArgInput<T>` is expected auto-lift to `{ $literal: value }`.

### 3.3 Guides and Messages

```ts
export function guide(
  text: TemplateStringsArray,
  ...holes: readonly FieldRef<string, unknown>[]
): Guide;

export function message<const Name extends string, P extends StructContract>(
  name: Name,
  def: {
    readonly payload: P;
    readonly template: Guide | ((payload: FieldRefsOf<P>) => Guide);
    readonly ack: AckDef;
  },
): MessageKind<Name, P>;

export const ack = {
  none(): AckDef;
  read(opts: { readonly within: number; readonly onMiss: NonEmpty<MissActionDef> }): AckDef;
  answer(opts: {
    readonly shape: "ack" | AnyContract;
    readonly within: number;
    readonly onMiss: NonEmpty<MissActionDef>;
  }): AckDef;
};

export const msg = { id, kind, toRole, case: msgCase };
export function redeliver(): MissActionDef;
export function openOnMiss(
  target: AnyProtocol | AnyProtocolRef,
  opts: { readonly for: AnyRole; readonly data: Readonly<Record<string, MissArgInput>> },
): MissActionDef;
```

- `guide` compiles its interpolation holes to logic-less `{{field}}` placeholders.
- In `message`, `template: (p) => guide\`${p.brief}\`` lets `tsrs` verify every placeholder against the payload contract's fields.
- `guide` is accepted only where `telar.spec/1` carries it on the wire: `message.template` today. Adding `guide` to steps, protocols, roles, classes, and contracts lands in the same PR as the wire field (`#147`, ADR 0044), so no authored guide is silently dropped (see §6, T2).

### 3.4 Roles, Classes, World Effects, and Bounds

```ts
export function role<const Name extends string, const Labels extends SeatLabelsDef = NoSeatLabels>(
  name: Name,
  def: {
    readonly view: "lineage" | "blind" | "all";
    readonly includePredecessor?: boolean;
    readonly seatLabels?: Labels;
  },
): Role<Name, Labels>;

export function roleView(
  target: AnyRole,
  view: "lineage" | "blind" | "all",
  opts?: { readonly includePredecessor?: boolean },
): RoleViewOverride;

export function defineClass<const Name extends string>(
  name: Name,
  def: {
    readonly authorized: NonEmpty<AnyRole>;
    readonly delegatedWhenAway?: readonly { readonly role: AnyRole; readonly for: AnyRole }[];
    readonly requires?: readonly AnyCheck[];
    readonly admitsImpossible?: boolean;
  },
): AuthClass<Name>;

export function check<const Id extends string, P extends StructContract>(
  id: Id,
  def: { readonly input: P; readonly evaluator?: string },
): Check<Id, P>; // callable: ciGreen({ repo, head }) -> Need

export function action<const Id extends string, In extends StructContract, Out extends AnyContract>(
  id: Id,
  def: {
    readonly input: In;
    readonly output: Out;
    readonly class?: AnyAuthClass;
    readonly revert?: AnyAction;
    readonly release?: AnyAction;
    readonly reversible?: boolean;
  },
): Action<Id, In, Out>; // callable: publish({ version }) -> Effect

export function bound(def: BoundSpecInput): InlineBound;
export function bound<const Name extends string>(name: Name, def: BoundSpecInput): NamedBound<Name>;
```

- A named `bound("exchanges", ...)` used on any step automatically registers `protocol.bounds["exchanges"]` and emits `{ ref: "exchanges" }` on each referencing step. An unnamed `bound({ max, onLimit })` emits an inline `BoundDecl`.
- When `byField.values` is empty, `byField` is omitted from the wire JSON.

### 3.5 Needs, Effects, Steps, Protocols, and Installation

```ts
// Needs
export function answer<R extends AnyRole | NonEmpty<AnyRole>, C extends AnyContract>(
  roles: R,
  shape: C,
  variantsOrOpts?:
    | NonEmpty<VariantsOf<C>>
    | { readonly variants?: NonEmpty<VariantsOf<C>>; readonly seatLabel?: SeatLabelReqOf<R> },
): Need;
export const authorize = Object.assign(
  (cls: AnyAuthClass): Need => ...,
  {
    fromField(fieldRef: FieldRef<string, string | undefined>, allowed: NonEmpty<AnyAuthClass>): Need => ...,
  },
);
export function childrenEnded(opts: {
  readonly protocol?: AnyProtocol | AnyProtocolRef;
  readonly where?: ChildFilterInput;
  readonly allowEmpty: boolean;
}): Need;
export function childrenIn<S extends string>(
  target: Protocol<string, S, string> | ProtocolRef<string, S, string>,
  state: NoInfer<S>,
  opts: { readonly where?: ChildFilterInput; readonly allowEmpty: boolean },
): Need;
export function childrenEndedIn<F extends string>(
  target: Protocol<string, string, F> | ProtocolRef<string, string, F>,
  state: NoInfer<F>,
  opts: { readonly where?: ChildFilterInput; readonly allowEmpty: boolean },
): Need;
export function casesEnded(opts: {
  readonly field: FieldRef<string, readonly CaseRef[] | undefined>;
}): Need;
export function received(
  msgKind: AnyMessageKind,
  opts: { readonly from: AnyRole | NonEmpty<AnyRole> },
): Need;
export function boundReached(stepName: string): Need;
export function anyOf(first: Need, second: Need, ...rest: readonly Need[]): Need;

// Effects
export function set<T>(target: FieldRef<string, T>, value: RecordInput<T>): Effect;
export function append<E>(target: FieldRef<string, readonly E[]>, item: RecordInput<E>): Effect;
export function openChild<T extends AnyProtocol | AnyProtocolRef>(
  target: T,
  opts: {
    readonly for: AnyRole;
    readonly seatScopeFrom?: string;
    readonly data: ChildDataInput<T>;
  },
): Effect;
export function emit<P extends StructContract>(
  msgKind: MessageKind<string, P>,
  opts: { readonly to: AnyRole; readonly payload?: ArgsFor<P> },
): Effect;

// Steps, protocols, installation, compile
export function step<const Name extends string, const From extends string, const To extends string>(
  name: Name,
  def: {
    readonly from: From;
    readonly to: To;
    readonly needs?: readonly Need[];
    readonly then?: readonly Effect[];
    readonly bound?: InlineBound | AnyNamedBound;
    readonly optional?: true;
  },
): Step<Name, From, To>;

export function protocolRef<
  const Name extends string,
  const S extends string = string,
  const F extends S = S,
>(name: Name, def?: { readonly states?: readonly S[]; readonly final?: readonly F[] }): ProtocolRef<Name, S, F>;

export function protocol<
  const Name extends string,
  const S extends string,
  const F extends NoInfer<S>,
>(
  name: Name,
  def: {
    readonly states: readonly [S, S, ...S[]];
    readonly start: NoInfer<S>;
    readonly final: readonly [F, ...F[]];
    readonly data: AnyFieldTable | AnyContract | FieldSchemaMap;
    readonly dataName?: string;
    readonly openDataName?: string;
    readonly predecessor?: {
      readonly field: FieldRef<string, string | undefined>;
      readonly protocol?: AnyProtocol | AnyProtocolRef;
    };
    readonly roleViews?: readonly RoleViewOverride[];
    readonly children?: readonly (AnyProtocol | AnyProtocolRef)[];
    readonly acks?: readonly { readonly message: AnyMessageKind; readonly ack: AckDef }[];
    readonly steps: readonly [Step<string, NoInfer<S>, NoInfer<S>>, ...Step<string, NoInfer<S>, NoInfer<S>>[]];
  },
): Protocol<Name, S, F>;

export function installation(def: {
  readonly name: string;
  readonly profile?: "m1";
  readonly governedBy: AnyAuthClass;
  readonly roles: readonly AnyRole[];
  readonly classes: readonly AnyAuthClass[];
  readonly root: AnyProtocol;
  readonly protocols: readonly AnyProtocol[];
  readonly checks?: readonly AnyCheck[];
  readonly actions?: readonly AnyAction[];
  readonly messages?: readonly AnyMessageKind[];
  readonly roster: RosterInput;
  readonly hooks?: { readonly send?: string };
}): Installation;

export function compile(inst: Installation): TelarSpecV1;
```

## 4. Worked Protocol: `guild`'s `conversation`

This is guild's full `conversation` protocol written with `telar/spec` (replacing `conversation.ts`, `field-table.ts`, `lower-schema.ts`, `builder.ts`, and `types.ts`):

```ts
import {
  ack,
  answer,
  append,
  authorize,
  bound,
  cause,
  casesEnded,
  childrenEnded,
  childrenEndedIn,
  contract,
  defineClass,
  emit,
  engine,
  fields,
  fromAnswer,
  guide,
  message,
  msg,
  openChild,
  openOnMiss,
  protocol,
  protocolRef,
  redeliver,
  role,
  roleView,
  set,
  step,
  t,
} from "telar/spec";

const HOUR_MS = 3_600_000;
const nonEmpty = t.string({ nonEmpty: true });
const agentText = (description: string, examples?: readonly string[]) =>
  t.string({ nonEmpty: true, audience: "agent", description, ...(examples ? { examples } : {}) });

// Roles and classes
const user = role("user", { view: "all" });
const chiefOfStaff = role("chief-of-staff", { view: "all" });
const lead = role("lead", { view: "lineage" });
const reviewer = role("reviewer", { view: "blind", seatLabels: { rung: ["cheap", "strong"] } });

const decideAsUser = defineClass("decide-as-user", {
  authorized: [user],
  delegatedWhenAway: [{ role: chiefOfStaff, for: user }],
});
const money = defineClass("money", { authorized: [user] });
const credentials = defineClass("credentials", { authorized: [user] });
const people = defineClass("people", { authorized: [user] });
const irreversible = defineClass("irreversible", { authorized: [user] });

const decisionClasses = [decideAsUser, money, credentials, people, irreversible] as const;

// Contracts (one type language: runtime TypeSchema + static TS inference)
const decisionClass = contract(
  "decision-class",
  t.enum(["decide-as-user", "money", "credentials", "people", "irreversible"], {
    audience: "agent",
    description: "Authorization class governing this decision",
  }),
);
const decisionOutcome = t.enum(["approve", "reject"], {
  audience: "agent",
  description: "Whether the pending operation is approved or rejected",
});

// (stdBrief, pendingOp, recordedDecision, talkingAnswer, waitingAnswer, reopenRequest
//  defined with the same contract()/t.* constructors; see Step 2 fixture for every field)

const askBriefPayload = contract("ask-brief-payload", { brief: stdBrief });
const missedAck = protocolRef("missed-ack");
const outcome = protocolRef("outcome");
const clarity = protocolRef("clarity", {
  states: ["asking-0", "deciding-0", "asking-1", "settled-yes", "settled-missing"],
  final: ["settled-yes", "settled-missing"],
});

const askBrief = message("ask-brief", {
  payload: askBriefPayload,
  template: (p) => guide`${p.brief}`,
  ack: ack.read({
    within: 4 * HOUR_MS,
    onMiss: [
      redeliver(),
      openOnMiss(missedAck, {
        for: chiefOfStaff,
        data: { message: msg.id, messageKind: msg.kind, toRole: msg.toRole },
      }),
    ],
  }),
});

// Case data: caller fields + engine-managed fields in one declaration
const conv = fields({
  kind: t.enum(["subject", "person", "ritual"]),
  title: nonEmpty,
  doneWhen: nonEmpty,
  area: nonEmpty,
  notes: t.array(nonEmpty),
  previousCase: t.optional(nonEmpty),
  escalationQuestion: engine(t.optional(nonEmpty), { allowFromParentEffect: true }),
  decisions: engine(t.array(recordedDecision), { default: [] }),
  pendingOperation: engine(t.optional(pendingOp)),
  pendingDecisionClass: engine(t.optional(decisionClass)),
  pendingBrief: engine(t.optional(stdBrief)),
  pendingAsk: engine(t.optional(nonEmpty)),
});

const decisionRoutes = [
  { decide: "DecideNonReserved", ask: "AskNonReserved", suffix: "non-reserved", cls: decideAsUser },
  { decide: "DecideSpend", ask: "AskSpend", suffix: "money", cls: money },
  { decide: "DecideCredential", ask: "AskCredential", suffix: "credentials", cls: credentials },
  { decide: "DecideExternalMessage", ask: "AskExternalMessage", suffix: "people", cls: people },
  { decide: "DecideIrreversible", ask: "AskIrreversible", suffix: "irreversible", cls: irreversible },
] as const;

export function conversationProtocol(opts: {
  readonly defaultMaxExchanges: number;
  readonly areaMaxExchanges: Readonly<Record<string, number>>;
}) {
  const exchanges = bound("exchanges", {
    max: opts.defaultMaxExchanges,
    byField: { field: conv.area, values: opts.areaMaxExchanges },
    onLimit: chiefOfStaff,
  });

  return protocol("conversation", {
    states: ["open", "talking", "checking-brief", "waiting-on-you", "closing", "closed"],
    start: "open",
    final: ["closed"],
    data: conv,
    predecessor: { field: conv.previousCase },
    roleViews: [roleView(chiefOfStaff, "lineage", { includePredecessor: true })],
    children: [outcome, clarity],
    steps: [
      step("start", { from: "open", to: "talking" }),
      step("exchange", {
        from: "talking",
        to: "talking",
        needs: [answer(chiefOfStaff, talkingAnswer, ["Note", "Reply"])],
        then: [append(conv.notes, fromAnswer("understood"))],
        bound: exchanges,
      }),
      ...decisionRoutes.map(({ decide, suffix, cls }) =>
        step(`decide-${suffix}`, {
          from: "talking",
          to: "talking",
          needs: [answer([user, chiefOfStaff], talkingAnswer, [decide]), authorize(cls)],
          then: [
            append(conv.decisions, {
              operation: fromAnswer("operation"),
              outcome: fromAnswer("outcome"),
              rationale: fromAnswer("rationale"),
              class: cls.name,
            }),
          ],
          bound: exchanges,
        }),
      ),
      step("order-outcome", {
        from: "talking",
        to: "talking",
        needs: [answer(chiefOfStaff, talkingAnswer, ["Order"])],
        then: [
          openChild(outcome, {
            for: lead,
            seatScopeFrom: "project",
            data: {
              project: fromAnswer("project"),
              title: fromAnswer("title"),
              doneWhen: fromAnswer("doneWhen"),
              subtraction: fromAnswer("subtraction"),
              governingDecisions: conv.decisions,
            },
          }),
        ],
        bound: exchanges,
      }),
      ...decisionRoutes.map(({ ask, suffix, cls }) =>
        step(`ask-${suffix}`, {
          from: "talking",
          to: "checking-brief",
          needs: [answer(chiefOfStaff, talkingAnswer, [ask])],
          then: [
            set(conv.pendingOperation, fromAnswer("operation")),
            set(conv.pendingDecisionClass, cls.name),
            set(conv.pendingBrief, fromAnswer("brief")),
            set(conv.pendingAsk, cause.fact),
            openChild(clarity, {
              for: reviewer,
              data: {
                question: "clarity",
                questionVersion: "1",
                outcomes: ["yes", "missing"],
                input: fromAnswer("brief"),
                subject: cause.fact,
              },
            }),
          ],
          bound: exchanges,
        }),
      ),
      step("brief-clear", {
        from: "checking-brief",
        to: "waiting-on-you",
        needs: [
          childrenEndedIn(clarity, "settled-yes", {
            where: { childField: "subject", parentField: conv.pendingAsk },
            allowEmpty: false,
          }),
        ],
        then: [emit(askBrief, { to: user, payload: { brief: conv.pendingBrief } })],
      }),
      step("brief-unclear", {
        from: "checking-brief",
        to: "talking",
        needs: [
          childrenEndedIn(clarity, "settled-missing", {
            where: { childField: "subject", parentField: conv.pendingAsk },
            allowEmpty: false,
          }),
        ],
      }),
      step("user-answers", {
        from: "waiting-on-you",
        to: "talking",
        needs: [answer(user, waitingAnswer, ["UserReply"])],
        then: [append(conv.notes, fromAnswer("reply"))],
      }),
      step("resolve-pending-decision", {
        from: "waiting-on-you",
        to: "talking",
        needs: [
          answer([user, chiefOfStaff], waitingAnswer, ["ResolveDecision"]),
          authorize.fromField(conv.pendingDecisionClass, decisionClasses),
        ],
        then: [
          append(conv.decisions, {
            operation: conv.pendingOperation,
            outcome: fromAnswer("outcome"),
            rationale: fromAnswer("rationale"),
            class: conv.pendingDecisionClass,
          }),
        ],
      }),
      step("begin-close", {
        from: "talking",
        to: "closing",
        needs: [answer([user, chiefOfStaff], talkingAnswer, ["CloseRequest"])],
      }),
      step("reopen-close", {
        from: "closing",
        to: "talking",
        needs: [answer([user, chiefOfStaff], reopenRequest)],
        bound: exchanges,
      }),
      step("finish", {
        from: "closing",
        to: "closed",
        needs: [childrenEnded({ allowEmpty: true })],
      }),
    ],
  });
}
```

For contrast, a small installation (`telar-proto/catalog/04-gated-train`) needs ~30 lines:

```ts
const version = contract("version-input", { version: t.string({ nonEmpty: true }) });
const decision = contract("release-decision", t.union({ Hold: {}, Publish: {} }));
const user = role("user", { view: "all" });
const usersYes = defineClass("users-yes", { authorized: [user], admitsImpossible: true });
const ciGreen = check("train.ci-green", { input: version });
const publish = defineAction({
  id: "releases/action/publish/1",
  input: version,
  output: contract("empty", {}),
  class: usersYes,
  reversible: false,
  run: () => ({}),
});

const releaseData = fields({ version: t.string({ nonEmpty: true }) });
const release = protocol("release", {
  states: ["boarded", "green", "published", "held"],
  start: "boarded",
  final: ["published", "held"],
  data: releaseData,
  steps: [
    step("ci-passes", { from: "boarded", to: "green", needs: [ciGreen({ version: releaseData.version })] }),
    step("publish", {
      from: "green",
      to: "published",
      needs: [answer(user, decision, ["Publish"]), authorize(usersYes)],
      then: [publish({ version: releaseData.version })],
    }),
    step("hold", { from: "green", to: "held", needs: [answer(user, decision, ["Hold"])] }),
  ],
});
```

## 5. What Each Layer Checks

| Layer | Enforces |
|---|---|
| **`tsrs` (compile time)** | `from`, `to`, `start`, `final` belong to `states`; `answer` variants belong to the union contract; `seatLabel` key/values belong to the role; `childrenEndedIn` names a final state; `casesEnded` names a `CaseRef[]` field; `check`/`action`/`emit` args match declared input/payload keys and types; `append` targets an array field; `message` template holes belong to payload fields; `anyOf` has >= 2 needs |
| **`compile()` (runtime)** | Identifier/namespaced/validator regexes; positive integers and finite bounds; no conflicting duplicate names (schemas, roles, classes, checks, actions, messages, steps, bounds); logic-less message templates; `root` in `protocols`, `governedBy` in `classes`; emits valid `TelarSpecV1` |
| **`telar-core` admission** | Graph reachability, unbounded cycles, ambiguous role debt shapes, unpayable authorizations, ack deadline/miss-action field fit, canonical JCS hashing |

## 6. Decisions (Architect review of #151, `review-telar-151.md`)

- **T1 (`record-data`: one canonical form).** `set`/`append` emit `value: { $answer: ... }` and never emit `fromAnswerField` (ADR 0040). Parity for guild's `conversation` port means admission and existing scenarios passing on the compiled spec, not an identical `casesHash` (open cases finish on their prior version per ADR 0008). `telar.spec/1` wire types still describe `fromAnswerField` until a later wire cleanup.
- **T2 (`guide` only where the wire carries it).** `telar/spec` accepts `guide` only on `message.template` today. Adding `guide` on steps, protocols, roles, classes, and contracts lands in the same PR that adds the wire field (`#147`, ADR 0044), so no authored guide is silently dropped.
- **T3 (Automatic schema collection only).** Any `Contract` referenced inside a protocol, check, action, message, or another contract emits `{ kind: "ref", schema: name }` and registers `schemas[name]` automatically. `installation({ schemas })` is omitted because unreferenced schemas are dead and a second registration path is drift (ADR 0040). Two distinct contracts with the same name remain a `compile()` error.
- **T4 (Scope boundary).** `telar/spec` covers spec authoring and `TelarSpecV1` wire types (`packages/telar`, export `"./spec"`). Scenario authoring (`telar/scenario`, T-B) and stdio/send-hook wire types remain separate subpaths tracked under #123 / T-B.
- **T5 (Delivery embedded in the `telar` binary).** Per ADR 0042 §4 ("no Node, no package manager"), the final delivery embeds `telar/spec` inside the `telar` binary (`.d.ts` written to telar's cache for `tsrs` and editors, ESM module resolved by `telar-js` in QuickJS, `telar init` writing `tsconfig.json`). That lands in lane B right after #121; until then, the `pnpm pack` tarball check is the interim outside proof, and #123 stays open until a scratch directory with only the `telar` binary resolves `telar/spec` via `telar check`.

## 7. Step 2 Verification Plan

1. **Catalog port:** port `telar-proto/catalog/04-gated-train` (checks, impossible action, governing class) to `telar/spec`, compile to `telar.spec/1`, and admit via the `telar` binary.
2. **Guild `conversation` parity fixture:** port guild's `conversation` protocol (17 steps, 20 schemas, messages, `exchanges` bound with `byField`, classes, roles) as a test fixture in `telar`, compile to `telar.spec/1` (with T1 `$answer` normalization), and admit via the `telar` binary.
3. **Interim outside check (telar#123, T5):** pack `packages/telar` into a tarball, install into a fresh scratch directory with no `telar` source checkout, run `tsrs --noEmit` (positive + `@ts-expect-error` negative checks), execute the consumer to emit `telar.spec/1` JSON, and admit it with the `telar` binary.
4. **Repo gates:** `just check` green with no new `just` recipes (TS checks wired inside existing recipes per `scripts/just-recipes.sh` / ADR 0040).

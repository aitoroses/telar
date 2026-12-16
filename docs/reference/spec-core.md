# Spec core

The `telar/spec` core surface declares an [installation](../learn/01-why-telar.md#installation), compiles it into `TelarSpecV1`, defines [roles](../learn/02-protocols-and-needs.md#role), [classes](../learn/02-protocols-and-needs.md#class), [checks](../learn/02-protocols-and-needs.md#check), [bounds](../learn/02-protocols-and-needs.md#bound), [messages](../learn/03-roles-seats-and-views.md#message), [protocols](../learn/01-why-telar.md#protocol), [steps](../learn/01-why-telar.md#step), [needs](../learn/02-protocols-and-needs.md#need), and [effects](../learn/02-protocols-and-needs.md#effect), and provides send-hook decoders, world powers, read test doubles, and ISO-UTC helpers. Schema and value-ref builders live in [Spec schema and values](spec-schema.md).

## Installation and compilation

### `defineInstallation`

```ts
import {
  defineInstallation, type AnyRunner, type AnySource,
  type DefineInstallationInput, type DefinedInstallation, type InstallationConfigBase,
} from "telar/spec";

defineInstallation satisfies {
  <const Name extends string, InputConfig extends InstallationConfigBase, OutputConfig extends InstallationConfigBase = InputConfig>(
    input: DefineInstallationInput<Name, InputConfig, OutputConfig> & { readonly config: (settings: InputConfig) => OutputConfig },
  ): DefinedInstallation<Name, InputConfig, OutputConfig>;
  <const Name extends string, const Runners extends readonly AnyRunner[] = readonly [], const Sources extends readonly AnySource[] = readonly []>(
    input: Omit<DefineInstallationInput<Name, InstallationConfigBase<Runners, Sources>, InstallationConfigBase<Runners, Sources>, Runners, Sources>, "config">,
  ): DefinedInstallation<Name, InstallationConfigBase<Runners, Sources>, InstallationConfigBase<Runners, Sources>, Runners, Sources>;
};
```

Wraps an [installation](../learn/01-why-telar.md#installation)'s `name`, `spec`, optional `config` normalizer, `pack`, `test`, `admit`, `warn` (non-blocking [`telar check`](cli.md#telar-check) warnings with optional read-only network power), `fills`, `views` (and deprecated `queries`), `runners`, `sources`, `evaluators`, [`upcasters`](upcasters.md), `observers`, `actions`, `seating`, `capabilities`, `opens`, and `wraps` into the frozen `DefinedInstallation` (`name`, `runners`, `sources`, `declare`, `config(settings)`, `call(frame)`) loaded from `telar.config.ts`. Throws `ViewError`, `QueryError`, `RunnerError`, `SourceError`, `EvaluatorError`, `UpcasterError`, `ObserverError`, or `ActionError` on duplicate or wrongly namespaced declarations; `call(frame)` converts typed plugin errors into `{ type: "error", id, code, message }`. See [Installation](../learn/01-why-telar.md#installation).

### `PluginCallError`

```ts
import { PluginCallError } from "telar/spec";

PluginCallError satisfies new (code: string, message: string) => Error & { readonly name: string; readonly code: string };
```

Typed refusal (`name: "PluginCallError"`) thrown by a `fills` handler or send hook inside [`defineInstallation`](#defineinstallation). `call(frame)` forwards `code` and `message` verbatim instead of wrapping them as `HANDLER_ERROR`. See [Installation](../learn/01-why-telar.md#installation).

### `installation`

```ts
import { installation, type AnyProtocol, type AnyRole, type Installation, type InstallationInput } from "telar/spec";

installation satisfies <R extends AnyRole, P extends AnyProtocol>(def: InstallationInput<R, P>) => Installation;
```

Builds a frozen uncompiled `Installation` AST from `name`, `roles`, `classes`, `root`, `protocols`, `roster`, and optional `profile: "m1"`, `checks`, `actions`, `messages`, `hooks`, and `rules`. Throws no errors; structural checks run in [`compile`](#compile). See [Installation](../learn/01-why-telar.md#installation).

### `compile`

```ts
import { compile, type Installation, type TelarSpecV1 } from "telar/spec";

compile satisfies (inst: Installation) => TelarSpecV1;
```

Validates an [`installation`](#installation) and lowers it to a `telar.spec/1` `TelarSpecV1` document, registering every referenced [contract](../learn/02-protocols-and-needs.md#contract), [check](../learn/02-protocols-and-needs.md#check), [action](../learn/02-protocols-and-needs.md#action), [message](../learn/03-roles-seats-and-views.md#message), and shared [bound](../learn/02-protocols-and-needs.md#bound). Throws [`SpecCompileError`](#speccompileerror) on invalid ids, duplicates, unknown references, conflicting definitions, bad template placeholders, or invalid grants, and `TypeError` on non-JSON literal values. See [Installation](../learn/01-why-telar.md#installation).

### `SpecCompileError`

```ts
import { SpecCompileError } from "telar/spec";

SpecCompileError satisfies new (path: string, message: string) => Error & { readonly name: string; readonly path: string };
```

Error (`name: "SpecCompileError"`) thrown by [`compile`](#compile) with `path` locating the failing spec field (for example `"protocols.review.steps[0].from"`) and `message` describing the violation. See [Installation](../learn/01-why-telar.md#installation).

## Roles, classes, checks, and bounds

### `role`

```ts
import { role, type BriefPiece, type Guide, type Role, type RoleBriefMap, type SeatLabelsDef, type ViewKind } from "telar/spec";

role satisfies <const Name extends string, const Labels extends SeatLabelsDef>(
  name: Name,
  def: { readonly view: ViewKind; readonly includePredecessor?: boolean; readonly seatLabels?: Labels; readonly guide?: Guide; readonly brief?: readonly BriefPiece[] | RoleBriefMap },
) => Role<Name, Labels>;
```

Declares a frozen `Role<Name, Labels>` with default [view](../learn/03-roles-seats-and-views.md#view) (`"all" | "lineage" | "blind"`) and optional `includePredecessor`, `seatLabels`, [`guide`](#guide), and `brief` — either a legacy `BriefPiece[]` array or a per-protocol [`RoleBriefMap`](spec-types.md#rolebriefmap) declaring `fields` and `sections` rendered in [`telar show`](cli.md#telar-show). Invalid names, duplicate labels, unknown brief pieces, unknown protocol keys, unknown fields, or invalid section declarations fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Role](../learn/02-protocols-and-needs.md#role) and [View](../learn/03-roles-seats-and-views.md#view).

### `roleBrief`

```ts
import { roleBrief, type AnyRole, type BriefPiece, type RoleBriefOverride } from "telar/spec";

roleBrief satisfies (target: AnyRole, pieces: readonly BriefPiece[]) => RoleBriefOverride;
```

Returns a frozen `RoleBriefOverride` replacing the ordered `brief` pieces shown to `target` in [`telar show`](cli.md#telar-show) inside a [protocol](../learn/01-why-telar.md#protocol)'s `roleBriefs` array. Unknown roles or invalid/duplicate pieces fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Role](../learn/02-protocols-and-needs.md#role) and [View](../learn/03-roles-seats-and-views.md#view).

### `roleView`

```ts
import { roleView, type AnyRole, type RoleViewOverride, type ViewKind } from "telar/spec";

roleView satisfies (target: AnyRole, view: ViewKind, opts?: { readonly includePredecessor?: boolean }) => RoleViewOverride;
```

Returns a frozen `RoleViewOverride` overriding `target`'s [view](../learn/03-roles-seats-and-views.md#view) (and optional `includePredecessor`) inside a [protocol](../learn/01-why-telar.md#protocol)'s `roleViews` array. Unknown roles fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [View](../learn/03-roles-seats-and-views.md#view).

### `defineClass`

```ts
import { defineClass, type AnyCheck, type AnyRole, type AuthClass, type DelegationInput, type EvidenceDelegationInput, type Guide, type NonEmpty } from "telar/spec";

defineClass satisfies <const Name extends string>(
  name: Name,
  def: { readonly authorized: NonEmpty<AnyRole>; readonly delegatedWhenAway?: readonly DelegationInput[]; readonly delegatedWithEvidence?: readonly EvidenceDelegationInput[]; readonly requires?: readonly AnyCheck[]; readonly admitsImpossible?: boolean; readonly guide?: Guide },
) => AuthClass<Name>;
```

Declares a frozen authorization `AuthClass<Name>` naming non-empty `authorized` [roles](../learn/02-protocols-and-needs.md#role), optional `delegatedWhenAway` entries, optional `delegatedWithEvidence` entries (see [`EvidenceDelegationInput`](spec-types.md#evidencedelegationinput) for path syntax, authority precedence, and citation scope), optional `requires` [checks](../learn/02-protocols-and-needs.md#check) (default `[]`), `admitsImpossible` (default `false`), and optional `guide`. Unknown roles, invalid delegations, or invalid checks fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Class](../learn/02-protocols-and-needs.md#class) and [Authorization](../learn/02-protocols-and-needs.md#authorization).

### `check`

```ts
import { check, type Check, type CheckObserveDecl, type EvaluatorId, type FieldHandlesOf, type FieldSchemaMap, type Guide, type StdEvaluatorId, type StructContract } from "telar/spec";

check satisfies <const Id extends string, InName extends string, F extends FieldSchemaMap>(
  id: Id,
  def: { readonly input: StructContract<InName, F>; readonly evaluator?: EvaluatorId | StdEvaluatorId; readonly observe?: CheckObserveDecl; readonly advisory?: boolean; readonly guide?: Guide | ((input: FieldHandlesOf<F>) => Guide) },
) => Check<Id, StructContract<InName, F>>;
```

Declares a [check](../learn/02-protocols-and-needs.md#check) (`<name>` or `<namespace>.<name>`) with struct `input` [contract](../learn/02-protocols-and-needs.md#contract) and optional `evaluator`, `observe` (`{ observer, params }`), `advisory` (default `false`), or `guide`. When `advisory: true`, `telar` observes and records the check's verdict and marks it advisory in views (`[advisory]` / `(advisory)`) without gating the step or raising broken-gate notices; advisory checks belong at a step's top-level `needs` and cannot appear inside [`anyOf`](#anyof), and promoting `advisory` from `true` to `false` (omitted in compiled JSON) changes the spec hash and appears in [`telar case`](cli.md#telar-case) spec history. Returns a frozen callable `Check` handle whose invocation `myCheck(args, opts?)` yields a `CheckNeedNode`. Declaring both `evaluator` and `observe`, invalid ids, or unknown `$check` param references fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Check](../learn/02-protocols-and-needs.md#check), [Evaluators](evaluators.md), and [Observers](observers.md).

### `bound`

```ts
import { bound, type BoundSpecInput, type InlineBound, type NamedBound } from "telar/spec";

bound satisfies {
  (def: BoundSpecInput): InlineBound;
  <const Name extends string>(name: Name, def: BoundSpecInput): NamedBound<Name>;
};
```

Declares a loop [bound](../learn/02-protocols-and-needs.md#bound) with `{ max, onLimit, byField?, guide? }`: pass `bound(def)` for an inline bound on one [step](../learn/01-why-telar.md#step), or `bound(name, def)` for a named bound shared across steps in a [protocol](../learn/01-why-telar.md#protocol). Calling `bound(name)` without `def` throws `Error`; non-positive `max`, unknown `onLimit` role, or conflicting shared bounds fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Bound](../learn/02-protocols-and-needs.md#bound).

## Messages, guides, and acknowledgments

### `guide`

```ts
import { guide, type FieldRef, type Guide } from "telar/spec";

type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<
  typeof guide,
  (text: TemplateStringsArray, ...holes: readonly (FieldRef | string)[]) => Guide
> = true;
```

Tagged template literal compiling interpolated `FieldRef` or plain `string` holes into `{{name}}` placeholders for [message](../learn/03-roles-seats-and-views.md#message) templates, role, class, schema, check, protocol, step, need, and bound guides, and [`defineView`](queries.md#defineview) `empty` messages (where string holes name view arguments). Returns a frozen `Guide`. Bad braces, logic prefixes, or unknown placeholder names fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror) or in [`admitView`](queries.md#admitview). See [Message](../learn/03-roles-seats-and-views.md#message).

### `message`

```ts
import { message, type AckDef, type FieldHandlesOf, type FieldSchemaMap, type Guide, type MessageKind, type StructContract } from "telar/spec";

message satisfies <const Name extends string, F extends FieldSchemaMap>(
  name: Name,
  def: { readonly payload: StructContract<string, F>; readonly template: Guide | ((payload: FieldHandlesOf<F>) => Guide); readonly ack: AckDef },
) => MessageKind<Name, StructContract<string, F>>;
```

Declares a frozen `MessageKind` with struct `payload` [contract](../learn/02-protocols-and-needs.md#contract), [`guide`](#guide) `template` (value or callback over payload field handles), and [`ack`](#ack) policy. Non-struct payloads, invalid template placeholders, or conflicting definitions fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Message](../learn/03-roles-seats-and-views.md#message) and [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `ack`

```ts
import { ack, type AckDef, type AnyContract, type MissActionDef, type NonEmpty } from "telar/spec";

ack satisfies {
  readonly none: () => AckDef;
  readonly read: (opts: { readonly within: number; readonly onMiss: NonEmpty<MissActionDef> }) => AckDef;
  readonly answer: (opts: { readonly shape: "ack" | AnyContract; readonly within: number; readonly onMiss: NonEmpty<MissActionDef> }) => AckDef;
};
```

Frozen namespace declaring a [message](../learn/03-roles-seats-and-views.md#message)'s [acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment) policy: `ack.none()`, `ack.read({ within, onMiss })` (`within` in ms), or `ack.answer({ shape, within, onMiss })` (`shape` is `"ack"` or a [contract](../learn/02-protocols-and-needs.md#contract)). Non-positive `within` or invalid `onMiss` targets fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `redeliver`

```ts
import { redeliver, type MissActionDef } from "telar/spec";

redeliver satisfies () => MissActionDef;
```

Returns frozen `{ kind: "redeliver" }` for [`ack`](#ack) `onMiss` lists, scheduling redelivery of the [message](../learn/03-roles-seats-and-views.md#message) when an [acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment) deadline expires. Throws no errors. See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `openOnMiss`

```ts
import { openOnMiss, type AnyRole, type MissActionDef, type MissArgInput, type ProtocolTarget } from "telar/spec";

openOnMiss satisfies (target: ProtocolTarget, opts: { readonly for: AnyRole; readonly data: Readonly<Record<string, MissArgInput>> }) => MissActionDef;
```

Returns a frozen `MissActionDef` for [`ack`](#ack) `onMiss` lists that opens a follow-up [case](../learn/01-why-telar.md#case) of `target` (`Protocol` or [`protocolRef`](#protocolref)) for `opts.for` with `opts.data` (using [`msg`](#msg), [`literal`](spec-schema.md#literal), or plain JSON values). Unknown roles or invalid protocol names fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `msg`

```ts
import { msg, type MessageArgRef } from "telar/spec";

msg satisfies { readonly id: MessageArgRef; readonly kind: MessageArgRef; readonly toRole: MessageArgRef; readonly case: MessageArgRef };
```

Frozen namespace of `MessageArgRef` handles (`msg.id`, `msg.kind`, `msg.toRole`, `msg.case`) used in [`openOnMiss`](#openonmiss) `data` maps to pass fields of the missed [message](../learn/03-roles-seats-and-views.md#message). Throws no errors. See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

## Protocols, steps, needs, and effects

### `protocol`

`orderBy` selects a string or enum data field that links cases to the same ordering group. A missing or empty value leaves the case ungrouped.

```ts
import {
  protocol, type AnyRole, type BriefPiece, type DisplaySectionInput, type Effect,
  type FieldHandlesOfProtocolData, type FieldRef, type Guide, type NonEmpty, type Protocol,
  type ProtocolAckOverride, type ProtocolDataInput, type ProtocolTarget, type RoleBriefOverride,
  type RoleViewOverride, type Step, type UpcasterId,
} from "telar/spec";

protocol satisfies <const Name extends string, const S extends string, const F extends NoInfer<S>, D extends ProtocolDataInput = ProtocolDataInput>(
  name: Name,
  def: {
    readonly states: readonly [S, S, ...S[]]; readonly start: NoInfer<S>; readonly final: NonEmpty<F>;
    readonly standing?: readonly NoInfer<S>[]; readonly orderBy?: string; readonly slots?: Readonly<Record<string, NonEmpty<NoInfer<S>>>>;
    readonly data: D; readonly dataName?: string; readonly openDataName?: string;
    readonly predecessor?: { readonly field: FieldRef<string, string | undefined>; readonly protocol?: ProtocolTarget };
    readonly roleViews?: readonly RoleViewOverride[]; readonly brief?: readonly BriefPiece[]; readonly roleBriefs?: readonly RoleBriefOverride[];
    readonly display?: {
      readonly title?: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide);
      readonly prompt?: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide);
      readonly link?: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide);
      readonly fields?: readonly (string | FieldRef)[];
      readonly sections?: readonly DisplaySectionInput[];
    };
    readonly guide?: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide);
    readonly children?: readonly ProtocolTarget[]; readonly acks?: readonly ProtocolAckOverride[];
    readonly upcaster?: UpcasterId;
    readonly withdraw?: {
      readonly roles: AnyRole | NonEmpty<AnyRole>;
      readonly states?: NonEmpty<NoInfer<S>>;
      readonly then?: readonly Effect[];
      readonly guide?: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide);
    };
    readonly steps: NonEmpty<Step<string, NoInfer<S>, NoInfer<S>>>;
  },
) => Protocol<Name, S, F, D>;
```

Declares a frozen `Protocol<Name, S, F, D>` with at least two `states`, `start`, non-empty `final`, optional `standing`, optional `slots` (mapping each named [slot](../learn/02-protocols-and-needs.md#slot) to the non-empty list of non-final states that occupy it), `data` ([`fields`](spec-schema.md#fields), a [contract](../learn/02-protocols-and-needs.md#contract), or a plain field map), optional `dataName`, `openDataName`, `predecessor`, `roleViews`, `brief`, `roleBriefs`, optional `display` (`title`, `prompt`, and `link` templates over case data, ordered `fields` list, and `sections` referencing declared views), `guide`, `children`, `acks`, an [`upcaster`](upcasters.md) id, an optional `withdraw` rule (`roles`, optional `states`, optional cleanup `then` effects, and optional `guide`), and non-empty `steps`. Duplicate states/steps, states outside `states`, standing or slot states also marked final, unknown display/section field references, or invalid references fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Protocol](../learn/01-why-telar.md#protocol).

### `protocolRef`

```ts
import { protocolRef, type ProtocolRef } from "telar/spec";

protocolRef satisfies <const Name extends string, const S extends string = string, const F extends NoInfer<S> = S>(
  name: Name,
  def?: { readonly states?: readonly S[]; readonly final?: readonly F[]; readonly standing?: readonly S[] },
) => ProtocolRef<Name, S, F>;
```

Creates a frozen forward reference `ProtocolRef<Name, S, F>` to a [protocol](../learn/01-why-telar.md#protocol) by name (with optional `states`, `final`, and `standing` sets for TypeScript checking) for [`openChild`](#openchild), [`childrenIn`](#childrenin), [`childrenEndedIn`](#childrenendedin), [`anyChildEndedIn`](#anychildendedin), or [`openOnMiss`](#openonmiss). Invalid names fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Protocol](../learn/01-why-telar.md#protocol).

### `step`

Set `order` to the answer field containing a target (`case:<id>` or `group:<key>`). A direct answer need supplies that field, a nonempty `reason` and a `position` of `first`, `before` or `clear`. For `before`, supply a different ranked target in `before`. For `first` and `before`, the optional integer `expiresAtMs` sets a future UTC deadline in milliseconds since the Unix epoch. Omitting it makes the position last until replaced or cleared. A case position overrides its group. Clearing it restores inheritance. Eligible ranked cases come first for slots and seat debts. A promotion never interrupts an occupant.

```ts
import { step, type Effect, type Guide, type Need, type Step, type StepBoundInput } from "telar/spec";

step satisfies <const Name extends string, const From extends string, const To extends string>(
  name: Name,
  def: { readonly from: From; readonly to: To; readonly needs?: readonly Need[]; readonly then?: readonly Effect[]; readonly bound?: StepBoundInput; readonly order?: string; readonly optional?: true; readonly guide?: Guide },
) => Step<Name, From, To>;
```

Declares a frozen `Step<Name, From, To>` inside a [protocol](../learn/01-why-telar.md#protocol) moving from `from` to `to` when all `needs` hold, running `then` [effects](../learn/02-protocols-and-needs.md#effect), with optional [`bound`](#bound), `optional: true`, and `guide`. An `optional: true` step is never listed as a debt, never counts as waiting and never makes the host wake its seat. The host still seats its role, and the seat may answer it with `telar answer <case>` whenever its needs hold. That command's draft offers the optional variants beside the required ones. Unknown states or duplicate step names fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Step](../learn/01-why-telar.md#step) and [Need](../learn/02-protocols-and-needs.md#need).

### `withGuide`

```ts
import { withGuide, type Guide, type Need } from "telar/spec";

withGuide satisfies (need: Need, g: Guide) => Need;
```

Returns a frozen shallow copy of `need` with `guide` set to `g.template`, for attaching a [`guide`](#guide) to composed needs such as [`anyOf`](#anyof) or [`checkFailed`](#checkfailed). Invalid placeholders fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Need](../learn/02-protocols-and-needs.md#need).

`telar case` displays an explicit need guide while that required condition is unmet. Attach the guide to the whole `anyOf` to explain the alternatives together. A satisfied or advisory need contributes no guide to `nextSteps`.

### `answer`

```ts
import { answer, type AnswerNeedOpts, type AnyContract, type Need, type NonEmpty, type Role, type SeatLabelsDef, type VariantsOf } from "telar/spec";

answer satisfies <L extends SeatLabelsDef, C extends AnyContract>(
  roles: Role<string, L> | NonEmpty<Role<string, L>>,
  shape: C,
  variantsOrOpts?: NonEmpty<VariantsOf<C>> | AnswerNeedOpts<VariantsOf<C>, L>,
) => Need;
```

Declares a frozen [answer](../learn/02-protocols-and-needs.md#answer) `Need` payable by `roles` (one `Role` or `NonEmpty<Role>`) in the `shape` [contract](../learn/02-protocols-and-needs.md#contract). Pass `variantsOrOpts` as a non-empty variant array or `{ variants?, seatLabel?, guide? }` to restrict union variants or require a seat label. Unknown roles fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Answer](../learn/02-protocols-and-needs.md#answer) and [Debt](../learn/03-roles-seats-and-views.md#debt).

### `anyChildEndedIn`

```ts
import {
  answer,
  anyChildEndedIn,
  contract,
  protocol,
  role,
  step,
  t,
  type ChildFilterInput,
  type Guide,
  type Need,
  type NonEmpty,
  type Protocol,
  type ProtocolRef,
} from "telar/spec";

anyChildEndedIn satisfies <F extends string>(
  target: Protocol<string, string, F> | ProtocolRef<string, string, F>,
  state: NoInfer<F> | NonEmpty<NoInfer<F>>,
  opts?: { readonly where?: ChildFilterInput; readonly allowEmpty?: false; readonly guide?: Guide },
) => Need;

const worker = role("worker", { view: "all" });
const endContract = contract("end", t.union({ Done: {}, Dropped: {} }));
const task = protocol("task", {
  states: ["open", "done", "dropped"],
  start: "open",
  final: ["done", "dropped"],
  data: {},
  steps: [
    step("finish", { from: "open", to: "done", needs: [answer(worker, endContract, ["Done"])] }),
    step("drop", { from: "open", to: "dropped", needs: [answer(worker, endContract, ["Dropped"])] }),
  ],
});

const anyDone = anyChildEndedIn(task, "done");
const anySettled = anyChildEndedIn(task, ["done", "dropped"], { allowEmpty: false });
void [anyDone, anySettled];
```

Returns a frozen structural `Need` (`condition: "any-ended-in"`) that holds when at least one matching child [case](../learn/01-why-telar.md#case) of `target` has closed in `state` (a single final state or a non-empty list of final states), even while sibling children remain open. Passing a single state lowers to `"state"` on the wire; passing a state list lowers to `"states"`. [`compile`](#compile) always writes `"allowEmpty": false` on the wire (per ADR 0027); `allowEmpty: true` is refused at compile time and admission, and wire specs that omit `allowEmpty` are refused at admission. Closing a matching child re-evaluates the parent in the same batch. Invalid protocol names, empty or duplicate state lists, or non-final states fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror) or at admission. See [Need](../learn/02-protocols-and-needs.md#need) and [Case](../learn/01-why-telar.md#case).

### `anyOf`

```ts
import { anyOf, type Need } from "telar/spec";

anyOf satisfies (first: Need, second: Need, ...rest: readonly Need[]) => Need;
```

Combines two or more [needs](../learn/02-protocols-and-needs.md#need) disjunctively into a frozen `Need` (`kind: "any-need"`) that holds when any branch holds. Errors in child needs fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Need](../learn/02-protocols-and-needs.md#need).

### `authorize`

```ts
import { authorize, type AnyAuthClass, type FieldRef, type Guide, type Need, type NonEmpty } from "telar/spec";

authorize satisfies {
  (cls: AnyAuthClass, opts?: { readonly guide?: Guide }): Need;
  readonly fromField: (fieldRef: FieldRef<string, string | undefined>, allowed: NonEmpty<AnyAuthClass>, opts?: { readonly guide?: Guide }) => Need;
};
```

Declares a frozen [authorization](../learn/02-protocols-and-needs.md#authorization) `Need` requiring a fixed [class](../learn/02-protocols-and-needs.md#class) (`authorize(cls, opts?)`), or reading the class name from a case field constrained to `allowed` (`authorize.fromField(fieldRef, allowed, opts?)`). Unknown classes fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Authorization](../learn/02-protocols-and-needs.md#authorization).

### `boundReached`

```ts
import { boundReached, type Guide, type Need } from "telar/spec";

boundReached satisfies (stepName: string, opts?: { readonly guide?: Guide }) => Need;
```

Returns a frozen `Need` (`kind: "bound-reached-need"`) that holds for an answer-driven step when the named [step](../learn/01-why-telar.md#step)'s [bound](../learn/02-protocols-and-needs.md#bound) has recorded `bound-limit-reached` or blocks the step (its count is at or above its effective limit, or it is locked), opening an escalation or fallback step without requiring an extra failing hit. Automatic, answer-free step selection still requires a recorded `bound-limit-reached`.

Inside [`anyOf`](#anyof), if any branch (including a nested `anyOf` branch) is an [`answer`](#answer) that matches the seat's submitted answer, `boundReached` within that `anyOf` uses the recorded-marker rule (requiring a recorded `bound-limit-reached` on linked-bound cases) rather than the blocked-bound fallback so the matching `answer` branch consumes the seat's answer instead of being short-circuited. When `anyOf` contains only unrelated answers that do not match the submitted answer, `boundReached` keeps the blocked-bound fallback so an outer remedy answer is offered and accepted ([ADR 0067](../adr/0067-bound-reached-holds-when-marked-or-bound-blocked-without-move-pruning.md)).

```ts
import { anyOf, answer, boundReached, contract, role, t } from "telar/spec";

const lead = role("lead", { view: "all" });
const choice = contract("choice", t.union({ Ping: {}, LoopEscalation: {} }));

// Unrelated answer inside anyOf: once "reopen" is blocked (even unmarked),
// LoopEscalation does not match Ping, so boundReached("reopen") holds and
// the outer LoopEscalation answer is offered and accepted.
const outerRemedyNeeds = [
  anyOf(boundReached("reopen"), answer(lead, choice, ["Ping"])),
  answer(lead, choice, ["LoopEscalation"]),
];

// Matching answer inside anyOf (direct or nested): once "reopen" is blocked
// without a recorded bound-limit-reached fact, boundReached("reopen") uses the
// recorded-marker rule so LoopEscalation takes the answer branch instead of
// leaving the seat's answer unconsumed.
const matchingAnyNeeds = [
  anyOf(boundReached("reopen"), answer(lead, choice, ["LoopEscalation"])),
];

void [outerRemedyNeeds, matchingAnyNeeds];
```

Invalid step names fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Bound](../learn/02-protocols-and-needs.md#bound).

### `casesEnded`

```ts
import { casesEnded, type CaseRef, type FieldRef, type Guide, type Need } from "telar/spec";

casesEnded satisfies (opts: { readonly field: FieldRef<string, readonly CaseRef[] | undefined>; readonly guide?: Guide }) => Need;
```

Returns a frozen `Need` (`kind: "cases-ended-need"`) that holds when every [case](../learn/01-why-telar.md#case) id in array field `opts.field` has reached a closed or cancelled phase. Throws no errors directly. See [Need](../learn/02-protocols-and-needs.md#need) and [Ref](../learn/02-protocols-and-needs.md#ref).

### `checkFailed`

```ts
import { checkFailed, type CheckNeedNode } from "telar/spec";

checkFailed satisfies (need: CheckNeedNode) => CheckNeedNode;
```

Returns a frozen copy of `need` with `expect: false` so the [step](../learn/01-why-telar.md#step) matches a failing [check](../learn/02-protocols-and-needs.md#check) observation. Throws no errors. See [Check](../learn/02-protocols-and-needs.md#check).

### `childrenEnded`

```ts
import { childrenEnded, type ChildFilterInput, type Guide, type Need, type ProtocolTarget } from "telar/spec";

childrenEnded satisfies (opts: { readonly protocol?: ProtocolTarget; readonly where?: ChildFilterInput; readonly allowEmpty: boolean; readonly guide?: Guide }) => Need;
```

Returns a frozen structural `Need` (`condition: "ended"`) that holds when all matching child [cases](../learn/01-why-telar.md#case) have ended, optionally filtered by `protocol` and `where: { childField, parentField }`, with `allowEmpty` governing zero matches. Invalid protocol names fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Need](../learn/02-protocols-and-needs.md#need) and [Case](../learn/01-why-telar.md#case).

### `childrenEndedIn`

```ts
import {
  answer,
  caseRef,
  childrenEndedIn,
  contract,
  fields,
  protocol,
  role,
  step,
  t,
  type CaseRef,
  type ChildFilterInput,
  type FieldRef,
  type Guide,
  type Need,
  type NonEmpty,
  type Protocol,
  type ProtocolRef,
} from "telar/spec";

childrenEndedIn satisfies <F extends string>(
  target: Protocol<string, string, F> | ProtocolRef<string, string, F>,
  state: NoInfer<F> | NonEmpty<NoInfer<F>>,
  opts: {
    readonly where?: ChildFilterInput;
    readonly allowEmpty: boolean;
    readonly replacements?: FieldRef<string, readonly { readonly part: CaseRef; readonly by: CaseRef }[] | undefined>;
    readonly guide?: Guide;
  },
) => Need;

const worker = role("worker", { view: "all" });
const endContract = contract("end", t.union({ Done: {}, Dropped: {} }));
const task = protocol("task", {
  states: ["open", "done", "dropped"],
  start: "open",
  final: ["done", "dropped"],
  data: {},
  steps: [
    step("finish", { from: "open", to: "done", needs: [answer(worker, endContract, ["Done"])] }),
    step("drop", { from: "open", to: "dropped", needs: [answer(worker, endContract, ["Dropped"])] }),
  ],
});

const split = fields({ replaced: t.optional(t.array(t.struct({ part: caseRef, by: caseRef }))) });

const allDone = childrenEndedIn(task, "done", { allowEmpty: false });
const allSettled = childrenEndedIn(task, ["done", "dropped"], { allowEmpty: false });
const allDoneOrReplaced = childrenEndedIn(task, "done", { allowEmpty: false, replacements: split.replaced });
void [allDone, allSettled, allDoneOrReplaced];
```

Returns a frozen structural `Need` (`condition: "ended-in"`) that holds when all matching child [cases](../learn/01-why-telar.md#case) of `target` have closed in `state` (a single final state or a non-empty list of final states), with `allowEmpty` governing zero matches. Passing a single state lowers to `"state"` on the wire (preserving existing spec hashes); passing a state list lowers to `"states"`. Invalid protocol names, empty or duplicate state lists, or non-final states fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror) or at admission.

`replacements` names a data field of the parent that lists `{ part, by }` pairs of [`CaseRef`](spec-schema.md#caseref)s, and lowers to that field's name. With it, a matching child that ended cancelled counts as ended in `state` when a pair names it as `part` and the `by` case exists, has the protocol of `target`, and is closed in one of the states. The `by` case need not be a child of this parent, so a part withdrawn and re-ordered under another case still counts once that case closes. Replacements do not chain: a `by` that was itself cancelled does not count, even when another pair names it as a `part`. When `by` closes, the parent is re-evaluated in the same batch, as with [`casesEnded`](#casesended). While every cancelled part without a closed replacement has an open `by` that could still count, the parent's other debts carry `waiting: false` in [`telar show`](cli.md#telar-show), as for an open `casesEnded` case: another mover can advance the case. An open `by` of another protocol does not count. A step refused for this need names the cancelled children with no closed replacement in every unmet need, including one inside an [`anyOf`](#anyof) whose alternatives all fail, and `telar status` lists them. Admission refuses `replacements` on any other children condition, and refuses a field that is not an array of structs whose required `part` and `by` are strings branded `CaseRef` with `CHILDREN_REPLACEMENTS_FIELD_NOT_PAIRS`. Without `replacements`, a cancelled child never meets the need. [ADR 0083](../adr/0083-a-split-parent-counts-a-cancelled-part-only-through-a-named-closed-replacement.md) records the rule. See [Need](../learn/02-protocols-and-needs.md#need) and [Case](../learn/01-why-telar.md#case).

### `childrenIn`

```ts
import { childrenIn, type ChildFilterInput, type Guide, type Need, type Protocol, type ProtocolRef } from "telar/spec";

childrenIn satisfies <S extends string>(
  target: Protocol<string, S, string> | ProtocolRef<string, S, string>,
  state: NoInfer<S>,
  opts: { readonly where?: ChildFilterInput; readonly allowEmpty: boolean; readonly guide?: Guide },
) => Need;
```

Returns a frozen structural `Need` (`condition: "state"`) that holds when all matching child [cases](../learn/01-why-telar.md#case) of `target` are currently in `state` (final or non-final). Invalid protocol or state names fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Need](../learn/02-protocols-and-needs.md#need) and [Case](../learn/01-why-telar.md#case).

### `parentField`

```ts
import { parentField, type FieldRef, type Guide, type Need } from "telar/spec";

parentField satisfies (opts: { readonly parentField: string | FieldRef; readonly op: "eq" | "ne"; readonly childField: string | FieldRef; readonly guide?: Guide }) => Need;
```

Returns a frozen `Need` (`kind: "parent-need"`) that lets a child [case](../learn/01-why-telar.md#case)'s [step](../learn/01-why-telar.md#step) read one field of its parent. It holds when the case has a parent and the parent's `opts.parentField` equals (`"eq"`) or differs from (`"ne"`) the case's own `opts.childField`. It never holds on a root case or while either field is absent. A batch that records data on the parent also re-evaluates the open children that wait on it, so a step needing only `parentField` is taken in the same batch as the parent's change. A debt whose step needs it is shown only while it holds. The need only reads: no case writes another. [`compile`](#compile) lowers it to the `"parent"` wire need; admission refuses a `childField` outside the child's data, a protocol no protocol opens as a child, and a `parentField` outside a parent's data. After a spec adoption, a child that [`openChild`](#openchild) opens starts on the adopted version when that version admits the open, and otherwise on its parent's version. A version admits an open when, in this order, it declares the child protocol, it declares the `opts.for` role, the child fits the parent it attaches to, if any, the child's data passes admission, and the `seatScopeFrom` field of an [`openChild`](#openchild), when set, is a non-empty string in that data. The child fits the parent when the parent's protocol opens the child protocol as a child, every [`childrenEnded`](#childrenended), [`childrenEndedIn`](#childrenendedin), [`anyChildEndedIn`](#anychildendedin), or [`childrenIn`](#childrenin) need on the parent's steps, including inside [`anyOf`](#anyof), that names the child protocol or no protocol fits the child protocol in the candidate version, and the data schema of the parent's protocol in the parent's pinned version declares every `parentField` the child's steps name, including inside [`anyOf`](#anyof). A children need fits when every state it names, if any, is a state of the child protocol (a final one for `childrenEndedIn` and `anyChildEndedIn`) and the child field of its filter, if any, is declared in the child protocol's data schema. These checks read schemas, not stored data, so an optional field that is unset still fits. A child that [`openOnMiss`](#openonmiss) opens takes the first of the adopted version, the attachment parent's version and the acknowledgment owner's version, each tried once, that admits the open. When no version admits it, the open records [`ack-miss-open-refused`](trail.md#fact-kinds) and no child opens. See [Need](../learn/02-protocols-and-needs.md#need) and [`childrenEnded`](#childrenended) for the other direction.

### `received`

```ts
import { received, type AnyMessageKind, type AnyRole, type Guide, type Need, type NonEmpty } from "telar/spec";

received satisfies (msgKind: AnyMessageKind, opts: { readonly from: AnyRole | NonEmpty<AnyRole>; readonly guide?: Guide }) => Need;
```

Returns a frozen `Need` (`kind: "message-need"`) that holds only when the triggering [message](../learn/03-roles-seats-and-views.md#message) in the current batch has kind `msgKind` and comes from a role in `opts.from`; it does not match historical messages recorded on the [case](../learn/01-why-telar.md#case) in earlier batches. Unknown roles or invalid messages fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Message](../learn/03-roles-seats-and-views.md#message) and [Need](../learn/02-protocols-and-needs.md#need).

### `slot`

```ts
import { slot, type Guide, type Need } from "telar/spec";

slot satisfies (name: string, opts?: { readonly guide?: Guide }) => Need;
```

Returns a frozen `Need` (`kind: "slot-need"`) gating a [step](../learn/01-why-telar.md#step) on named [slot](../learn/02-protocols-and-needs.md#slot) `name` declared in the protocol's `slots` map. It holds when no capacity limit is adopted for `name`, when the case already occupies `name`, or when current occupancy plus the number of higher-priority ready peers waiting ahead of this case is strictly less than the adopted limit (`used + ahead < limit`). A peer ahead blocks admission only when occupants and higher-priority ready peers together claim all available places. A numeric limit allows all eligible work. A limit of `{ limit: 3, reserved: 1 }` allows three occupants in total and at most two unranked occupants. Ranked occupants can use any opening. A reservation can leave capacity idle. Within each explicit position, returning cases precede new cases, with FIFO state-entry order within each tier. Unknown slot names fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Slot](../learn/02-protocols-and-needs.md#slot) and [Need](../learn/02-protocols-and-needs.md#need).

### `set`

```ts
import { set, type Effect, type FieldRef, type RecordInput } from "telar/spec";

set satisfies <T>(target: FieldRef<string, T>, value: RecordInput<T>) => Effect;
```

Returns a frozen step [effect](../learn/02-protocols-and-needs.md#effect) (`mode: "set"`) overwriting [case](../learn/01-why-telar.md#case) field `target` with `value` ([`fromAnswer`](spec-schema.md#fromanswer), [`seat`](spec-schema.md#seat), [`cause`](spec-schema.md#cause), [`currentCase`](spec-schema.md#currentcase), another `FieldRef`, a JSON literal, or a struct map of `ArgInput`s). Non-JSON literal values throw `TypeError` in [`compile`](#compile). See [Effect](../learn/02-protocols-and-needs.md#effect).

### `append`

```ts
import { append, type Effect, type FieldRef, type RecordInput } from "telar/spec";

append satisfies <E>(target: FieldRef<string, readonly E[]>, item: RecordInput<E>) => Effect;
```

Returns a frozen step [effect](../learn/02-protocols-and-needs.md#effect) (`mode: "append"`) appending `item` to array [case](../learn/01-why-telar.md#case) field `target`. Non-JSON literal values throw `TypeError` in [`compile`](#compile). See [Effect](../learn/02-protocols-and-needs.md#effect).

### `emit`

```ts
import { emit, type AnyRole, type AnyStructContract, type ArgsForContract, type Effect, type MessageKind } from "telar/spec";

emit satisfies <P extends AnyStructContract>(msgKind: MessageKind<string, P>, opts: { readonly to: AnyRole; readonly payload?: ArgsForContract<P> }) => Effect;
```

Returns a frozen step [effect](../learn/02-protocols-and-needs.md#effect) (`kind: "emit-message-effect"`) recording and queuing a [message](../learn/03-roles-seats-and-views.md#message) of kind `msgKind` addressed to `opts.to` with optional `opts.payload`. Unknown roles or invalid messages fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Message](../learn/03-roles-seats-and-views.md#message) and [Effect](../learn/02-protocols-and-needs.md#effect).

### `openChild`

```ts
import { openChild, type AnyRole, type Effect, type FieldRef, type ProtocolTarget } from "telar/spec";

openChild satisfies (target: ProtocolTarget, opts: { readonly under?: ProtocolTarget; readonly for: AnyRole; readonly seatScopeFrom?: string | FieldRef; readonly data: Readonly<Record<string, unknown>> }) => Effect;
```

Returns a frozen step [effect](../learn/02-protocols-and-needs.md#effect) (`kind: "open-child-effect"`) opening a child [case](../learn/01-why-telar.md#case) of `target` for `opts.for` with `opts.data` and optional `seatScopeFrom` field. When `opts.under` is omitted, the opened case attaches under the step's case and [`compile`](#compile) adds `target` to the declaring protocol's `children`. When `opts.under` is set, the opened case attaches under the nearest open strict ancestor of that protocol (keeping the step's case as causal origin, so it survives `withdraw` of the opener or intermediate ancestors below `opts.under`), [`compile`](#compile) does not add `target` to the declaring protocol's `children`, and admission checks that `opts.under` exists, lists `target` in its `children`, and is a strict ancestor of the declaring protocol; at runtime, a step whose `opts.under` has no open matching ancestor (or whose attachment ancestor's pinned spec does not list `target` in `children`) is ineligible (not listed or taken, and direct submission refuses atomically). Unknown roles or invalid protocol names fail in [`compile`](#compile) with [`SpecCompileError`](#speccompileerror). See [Effect](../learn/02-protocols-and-needs.md#effect) and [Case](../learn/01-why-telar.md#case).

### `cancelChildren`

```ts
import { cancelChildren, type ArgInput, type Effect } from "telar/spec";

cancelChildren satisfies (opts: { readonly reason: ArgInput<string> }) => Effect;
```

Returns a frozen step [effect](../learn/02-protocols-and-needs.md#effect) (`kind: "cancel-children-effect"`) lowered by [`compile`](#compile) to `{ kind: "cancel-children", reason }` that cancels every open descendant [case](../learn/01-why-telar.md#case) deepest-first with the resolved `reason` and records each `child-ended` before `case-closed`, all in one atomic batch. Spec admission restricts `cancel-children` to steps entering a final state, at most once per step, never paired with [`openChild`](#openchild), and requires `reason` to statically resolve to a non-empty string (a non-empty string literal, a required non-empty string or enum case/answer field, or [`seat`](spec-schema.md#seat)/[`cause`](spec-schema.md#cause)/[`currentCase`](spec-schema.md#currentcase)). A final step with `cancelChildren` is payable while children are open and does not cause open children to suppress `waiting` on sibling debts in the same state; final steps without it still refuse open children. Non-JSON literal reasons throw `TypeError` in [`compile`](#compile). See [Effect](../learn/02-protocols-and-needs.md#effect) and [Case](../learn/01-why-telar.md#case).

## Send hooks, powers, read, and ISO UTC

### `decodeSendHookArgs`

```ts
import { decodeSendHookArgs, type SendHookArgs } from "telar/spec";

decodeSendHookArgs satisfies (raw: unknown) => SendHookArgs;
```

Decodes and strictly validates the wire object passed to a [send hook](../learn/03-roles-seats-and-views.md#send-hook) (`subject`, `case`, `toRole`, `seat`, `rendered`), rejecting unknown keys or wrong types. Throws [`PluginCallError`](#plugincallerror) (`"INVALID_INPUT"`) naming the failing field path. See [Send hook](../learn/03-roles-seats-and-views.md#send-hook).

### `decodeSendVerdict`

```ts
import { decodeSendVerdict, type SendVerdict } from "telar/spec";

decodeSendVerdict satisfies (raw: unknown) => SendVerdict;
```

Decodes a [send hook](../learn/03-roles-seats-and-views.md#send-hook) verdict (`{ allow: true }` with no extra keys, or `{ allow: false, reason }` with a non-empty `reason`), matching `telar-core`'s wire decoder. Throws [`PluginCallError`](#plugincallerror) (`"INVALID_VERDICT"`) on malformed input. See [Send hook](../learn/03-roles-seats-and-views.md#send-hook).

### `PowerError`

```ts
import { PowerError } from "telar/spec";

PowerError satisfies new (code: string, message: string) => Error & { readonly name: string; readonly code: string };
```

Error (`name: "PowerError"`) thrown by [`hostWorldPowers`](#hostworldpowers) and [`fakeFiles`](#fakefiles) on ungranted powers (`"GRANT_REFUSED"`), invalid query arguments (`"INVALID_QUERY_ARGS"`), or malformed host bridge replies (`"POWER_ERROR"`). See [Installation](../learn/01-why-telar.md#installation).

### `fakeFiles`

```ts
import { fakeFiles, type FakeFilesInput, type WorldFilesPower } from "telar/spec";

fakeFiles satisfies (input?: FakeFilesInput) => WorldFilesPower;
```

Returns a frozen in-memory `WorldFilesPower` (`read`, `write`, `remove`, `removeDir`, `checkWritable`) test double enforcing relative-path containment (rejecting leading `/`, `..`, and control characters, and refusing root deletion in `removeDir`) and read-only roots (`"config"` is always read-only; providing `roots` restricts access to listed roots). Throws [`PowerError`](#powererror) (`"GRANT_REFUSED"`) on escape, ungranted root, or read-only writes. See [Installation](../learn/01-why-telar.md#installation).

### `hostWorldPowers`

```ts
import { hostWorldPowers, type WorldPowers } from "telar/spec";

hostWorldPowers satisfies () => WorldPowers;
```

Returns the frozen live `WorldPowers` facade (`process`, `files`, `network`, `read`, `roots`) backed by the QuickJS host bridges granted under `roster.grants[<namespace>]`. Used internally by [`defineInstallation`](#defineinstallation) and as default powers in [contract checks](contract.md). Throws [`PowerError`](#powererror) (`"GRANT_REFUSED"`, `"POWER_ERROR"`, or `"INVALID_QUERY_ARGS"`). See [Installation](../learn/01-why-telar.md#installation) and [Trail](../learn/01-why-telar.md#trail).

### `fakeRead`

```ts
import { fakeRead, type FakeReadSeat, type InstanceCaseStatus, type Read, type ShowCase } from "telar/spec";

fakeRead satisfies (input?: {
  readonly cases?: readonly ShowCase[];
  readonly seats?: readonly FakeReadSeat[];
  readonly rows?: Readonly<Record<string, readonly unknown[]>>;
  readonly rules?: unknown;
  readonly instanceCases?: Readonly<Record<string, Readonly<Record<string, InstanceCaseStatus>>>>;
}) => Read;
```

Returns a frozen in-memory `Read` (`case`, `lineage`, `seats`, `query`, `rules`, `instanceCase`) test double over fixed data (`rules` defaults to `{}`; missing `instanceCases` default to `{ exists: false }`). Enforces no [view](../learn/03-roles-seats-and-views.md#view) filtering; `read.query` throws [`ViewError`](queries.md#viewerror) (`ROW_DECODE_ERROR` or `MISSING_COLUMN_ROLE`) if `rows[view.name]` fails row decoding or omits a column role. See [View](../learn/03-roles-seats-and-views.md#view) and [Trail](../learn/01-why-telar.md#trail).

### `formatIsoUtc`

```ts
import { formatIsoUtc } from "telar/spec";

formatIsoUtc satisfies (ms: number) => string;
```

Formats epoch milliseconds `ms` as canonical `YYYY-MM-DDTHH:MM:SS.sssZ` without `Date` (omitted in `telar`'s QuickJS sandbox). Throws no errors. See [Trail](../learn/01-why-telar.md#trail).

### `isCanonicalIsoUtc`

```ts
import { isCanonicalIsoUtc } from "telar/spec";

isCanonicalIsoUtc satisfies (value: string) => boolean;
```

Returns `true` only when `value` matches exact millisecond UTC format `YYYY-MM-DDTHH:MM:SS.sssZ` and names a valid calendar instant. Throws no errors. See [Trail](../learn/01-why-telar.md#trail).

### `parseIsoUtc`

```ts
import { parseIsoUtc } from "telar/spec";

parseIsoUtc satisfies (value: string) => number | undefined;
```

Pure parser converting `YYYY-MM-DDTHH:MM:SSZ` or `YYYY-MM-DDTHH:MM:SS.sssZ` to epoch milliseconds without `Date`, returning `undefined` on malformed input or invalid calendar dates. Throws no errors. See [Trail](../learn/01-why-telar.md#trail).

### `zoneOffset`

```ts
import { zoneOffset } from "telar/spec";

zoneOffset satisfies (zone: string, epochMs: number) => number | undefined;
```

Queries the host's bundled IANA tzdb bridge (`__telar_zone_offset`) for `zone`'s UTC offset in minutes at `epochMs` (truncated to an integer), returning `undefined` for unknown zones or when the bridge is absent. Throws no errors. See [Installation](../learn/01-why-telar.md#installation).

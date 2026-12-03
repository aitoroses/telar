# Spec types

TypeScript authoring types exported by `telar/spec` for [installations](../learn/01-why-telar.md#installation), [roles](../learn/02-protocols-and-needs.md#role), [classes](../learn/02-protocols-and-needs.md#class), [checks](../learn/02-protocols-and-needs.md#check), [messages](../learn/03-roles-seats-and-views.md#message), [bounds](../learn/02-protocols-and-needs.md#bound), [protocols](../learn/01-why-telar.md#protocol), [steps](../learn/01-why-telar.md#step), [schemas](../learn/02-protocols-and-needs.md#schema), [contracts](../learn/02-protocols-and-needs.md#contract), and value refs. Value constructors live in [Spec core](spec-core.md) and [Spec schema and values](spec-schema.md).

## Installation and compilation

### `AdmissionProblem`

```ts
import type { AdmissionProblem } from "telar/spec";
export const check = (v: AdmissionProblem): { readonly path: string; readonly message: string; readonly fix: string } => v;
```

Configuration validation problem returned by `admit` in [`defineInstallation`](spec-core.md#defineinstallation), carrying `path`, `message`, and `fix`. See [Installation](../learn/01-why-telar.md#installation).

### `ConfiguredInstallation`

```ts
import type { ConfiguredInstallation, InstallationConfigBase, TelarSpecV1 } from "telar/spec";
export const check = (v: ConfiguredInstallation<InstallationConfigBase>): InstallationConfigBase & { readonly spec: TelarSpecV1 } => v;
```

Result of calling `DefinedInstallation.config(settings)` from [`defineInstallation`](spec-core.md#defineinstallation): the normalized `OutputConfig` intersected with the compiled `spec: TelarSpecV1`. See [Installation](../learn/01-why-telar.md#installation).

### `DeclareFrame`

```ts
import type { DeclareFrame } from "telar/spec";
export const check = <N extends string>(v: DeclareFrame<N>): { readonly type: "declare"; readonly v: 1; readonly name: N; readonly capabilities: readonly string[]; readonly opens: readonly string[]; readonly fills: readonly string[]; readonly wraps: readonly string[] } => v;
```

Frozen plugin declaration frame exposed as `DefinedInstallation.declare` by [`defineInstallation`](spec-core.md#defineinstallation), advertising `name`, `capabilities`, `opens`, `fills`, and `wraps`. See [Installation](../learn/01-why-telar.md#installation).

### `DefineInstallationInput`

```ts
import type { DefineInstallationInput, InstallationConfigBase } from "telar/spec";
export const check = (v: DefineInstallationInput<"acme", InstallationConfigBase>): Pick<DefineInstallationInput<"acme", InstallationConfigBase>, "name" | "spec" | "config" | "pack" | "test" | "admit" | "fills" | "queries" | "runners" | "sources" | "evaluators" | "observers" | "actions" | "seating" | "capabilities" | "opens" | "wraps"> => v;
```

Input object accepted by [`defineInstallation`](spec-core.md#defineinstallation), binding `name` and `spec` with optional `config`, `pack`, `test`, `admit`, `fills`, `queries`, `runners`, `sources`, `evaluators`, `observers`, `actions`, `seating`, `capabilities`, `opens`, and `wraps`. See [Installation](../learn/01-why-telar.md#installation).

### `DefinedInstallation`

```ts
import type { AnyRunner, AnySource, ConfiguredInstallation, DeclareFrame, DefinedInstallation, InstallationCallReply, InstallationConfigBase } from "telar/spec";
export const check = (v: DefinedInstallation<"acme", InstallationConfigBase>): { readonly name: "acme"; readonly runners: readonly AnyRunner[]; readonly sources: readonly AnySource[]; readonly declare: DeclareFrame<"acme">; readonly config: (s: InstallationConfigBase) => ConfiguredInstallation<InstallationConfigBase>; readonly call: (frame: unknown) => InstallationCallReply } => v;
```

Frozen installation object returned by [`defineInstallation`](spec-core.md#defineinstallation), exposing `name`, `runners`, `sources`, `declare`, `config(settings)`, and `call(frame)`. See [Installation](../learn/01-why-telar.md#installation).

### `InstallationCallReply`

```ts
import type { InstallationCallReply } from "telar/spec";
export const check = (v: InstallationCallReply): { readonly type: "answer"; readonly id: string; readonly value: unknown } | { readonly type: "error"; readonly id: string; readonly code: string; readonly message: string } => v;
```

Tagged reply returned by `DefinedInstallation.call(frame)` from [`defineInstallation`](spec-core.md#defineinstallation): either `{ type: "answer", id, value }` or `{ type: "error", id, code, message }`. See [Installation](../learn/01-why-telar.md#installation).

### `InstallationConfigBase`

```ts
import type { AnyRunner, AnySource, InstallationConfigBase, Seating, SourcesConfig } from "telar/spec";
export const check = (v: InstallationConfigBase<readonly AnyRunner[], readonly AnySource[]>): { readonly name: string; readonly seating?: Seating<readonly AnyRunner[]>; readonly sources?: SourcesConfig<readonly AnySource[]> } => v;
```

Base shape for installation configuration settings accepted by [`defineInstallation`](spec-core.md#defineinstallation), carrying required `name` plus optional `seating` and `sources`. See [Instance](../learn/05-versions-and-queries.md#instance).

### `InstallationTest`

```ts
import type { TelarScenarioV1 } from "telar/scenario";
import type { InstallationTest, TrailProof } from "telar/spec";
export const check = (v: InstallationTest): { readonly scenario: TelarScenarioV1; readonly proofs?: readonly TrailProof[]; readonly failsWith?: undefined } | { readonly scenario: TelarScenarioV1; readonly failsWith: string; readonly proofs?: undefined } => v;
```

One test entry yielded by `test` in [`defineInstallation`](spec-core.md#defineinstallation): either a passing `scenario` with optional [`TrailProof`](#trailproof) checks, or a mutant `scenario` with `failsWith` (and no `proofs`). See [Scenario](../learn/05-versions-and-queries.md#scenario).

### `SeatingFor`

```ts
import type { AnyRunner, DefinedInstallation, InstallationConfigBase, Seating, SeatingFor } from "telar/spec";
export const check = (v: SeatingFor<DefinedInstallation<"a", InstallationConfigBase, InstallationConfigBase, readonly AnyRunner[]>>): Seating<readonly AnyRunner[]> => v;
```

Utility type extracting the typed `Seating<Runners>` configuration shape from a [`DefinedInstallation`](#definedinstallation) or any object carrying `runners`. See [Runner](../learn/04-world-and-powers.md#runner).

### `SourcesFor`

```ts
import type { AnySource, DefinedInstallation, InstallationConfigBase, SourcesConfig, SourcesFor } from "telar/spec";
export const check = (v: SourcesFor<DefinedInstallation<"a", InstallationConfigBase, InstallationConfigBase, readonly [], readonly AnySource[]>>): SourcesConfig<readonly AnySource[]> => v;
```

Utility type extracting the typed `SourcesConfig<Sources>` configuration shape from a [`DefinedInstallation`](#definedinstallation) or any object carrying `sources`. See [Source](../learn/04-world-and-powers.md#source).

### `TrailProof`

```ts
import type { Query, QueryArgInput, QueryArgs, TrailProof } from "telar/spec";
export const check = <Row, A extends QueryArgs>(v: TrailProof<Row, A>): { readonly query: Query<Row, A>; readonly args?: QueryArgInput<A>; readonly rows: readonly Row[] } => v;
```

Query assertion attached to a passing [`InstallationTest`](#installationtest) in [`defineInstallation`](spec-core.md#defineinstallation), naming a declared `query`, optional `args`, and expected decoded `rows`. See [Query](../learn/05-versions-and-queries.md#query) and [Scenario](../learn/05-versions-and-queries.md#scenario).

### `Installation`

```ts
import type { AnyAction, AnyAuthClass, AnyCheck, AnyMessageKind, AnyProtocol, AnyRole, Installation, RosterInput } from "telar/spec";
export const check = (v: Installation): { readonly kind: "installation"; readonly name: string; readonly roles: readonly AnyRole[]; readonly classes: readonly AnyAuthClass[]; readonly root: AnyProtocol; readonly protocols: readonly AnyProtocol[]; readonly checks: readonly AnyCheck[]; readonly actions: readonly AnyAction[]; readonly messages: readonly AnyMessageKind[]; readonly roster: RosterInput } => v;
```

Frozen uncompiled AST returned by [`installation`](spec-core.md#installation) and lowered to `TelarSpecV1` by [`compile`](spec-core.md#compile). See [Installation](../learn/01-why-telar.md#installation).

### `InstallationInput`

```ts
import type { AnyProtocol, AnyRole, InstallationInput } from "telar/spec";
export const check = (v: InstallationInput<AnyRole, AnyProtocol>): Pick<InstallationInput, "name" | "profile" | "roles" | "classes" | "root" | "protocols" | "checks" | "actions" | "messages" | "roster" | "hooks" | "rules"> => v;
```

Input object accepted by [`installation`](spec-core.md#installation), tying declared `roles` and `protocols` into the type-checked [`RosterInput`](#rosterinput) bindings. See [Installation](../learn/01-why-telar.md#installation).

### `RosterInput`

```ts
import type { GranteeGrantsDecl, RoleBindingDecl, RosterInput, SeatBindingDecl } from "telar/spec";
export const check = (v: RosterInput<"lead", "repo", "work">): { readonly seating: Readonly<Record<string, SeatBindingDecl>>; readonly bindings?: { readonly lead?: RoleBindingDecl<"repo", "work"> }; readonly caps: Readonly<Record<string, number>>; readonly spendCapUsd?: number; readonly grants?: Readonly<Record<string, GranteeGrantsDecl>> } => v;
```

Roster section inside [`InstallationInput`](#installationinput) and [`Installation`](#installation), specifying `seating`, optional per-role `bindings`, concurrency `caps`, optional `spendCapUsd`, and `grants`. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

## Guides, roles, classes, checks, messages, and bounds

### `Guide`

```ts
import type { FieldRef, Guide } from "telar/spec";
export const check = (v: Guide): { readonly kind: "guide"; readonly text: readonly string[]; readonly holes: readonly FieldRef[]; readonly template: string } => v;
```

Frozen template object returned by [`guide`](spec-core.md#guide), holding literal `text` segments, interpolated [`FieldRef`](#fieldref) `holes`, and the lowered `{{field}}` `template` string. See [Message](../learn/03-roles-seats-and-views.md#message).

### `AckDef`

```ts
import type { AckDef, AnyContract, MissActionDef, NonEmpty } from "telar/spec";
export const check = (v: AckDef): { readonly kind: "none" } | { readonly kind: "read"; readonly within: number; readonly onMiss: NonEmpty<MissActionDef> } | { readonly kind: "answer"; readonly shape: "ack" | AnyContract; readonly within: number; readonly onMiss: NonEmpty<MissActionDef> } => v;
```

Acknowledgment policy AST produced by [`ack`](spec-core.md#ack) (`ack.none()`, `ack.read(...)`, `ack.answer(...)`) and attached to a [`MessageKind`](#messagekind) or [`ProtocolAckOverride`](#protocolackoverride). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `AnyAuthClass`

```ts
import type { AnyAuthClass, AuthClass } from "telar/spec";
export const check = (v: AuthClass<"ops">): AnyAuthClass => v;
```

Erased alias for [`AuthClass`](#authclass) with an arbitrary class name, used in heterogeneous class arrays and [`authorize`](spec-core.md#authorize) inputs. See [Class](../learn/02-protocols-and-needs.md#class).

### `AnyCheck`

```ts
import type { AnyCheck, Check } from "telar/spec";
export const check = (v: Check): AnyCheck => v;
```

Erased alias for [`Check`](#check) with arbitrary id and input contract, used in installation `checks` lists and class `requires` arrays. See [Check](../learn/02-protocols-and-needs.md#check).

### `AnyMessageKind`

```ts
import type { AnyMessageKind, MessageKind } from "telar/spec";
export const check = (v: MessageKind): AnyMessageKind => v;
```

Erased alias for [`MessageKind`](#messagekind) with arbitrary name and payload contract, used in installation `messages`, [`received`](spec-core.md#received), and [`ProtocolAckOverride`](#protocolackoverride). See [Message](../learn/03-roles-seats-and-views.md#message).

### `AnyNamedBound`

```ts
import type { AnyNamedBound, NamedBound } from "telar/spec";
export const check = (v: NamedBound<"reopen">): AnyNamedBound => v;
```

Erased alias for [`NamedBound`](#namedbound) with an arbitrary bound name, accepted as part of [`StepBoundInput`](#stepboundinput). See [Bound](../learn/02-protocols-and-needs.md#bound).

### `AnyRole`

```ts
import type { AnyRole, Role } from "telar/spec";
export const check = (v: Role): AnyRole => v;
```

Erased alias for [`Role`](#role) with arbitrary name and label map, used wherever a builder accepts any declared role. See [Role](../learn/02-protocols-and-needs.md#role).

### `ArgsForContract`

```ts
import type { ArgsForContract, ArgInput, OptionalType, StructContract, TypeDef } from "telar/spec";
export const check = (v: ArgsForContract<StructContract<"c", { a: TypeDef<string>; b: OptionalType<TypeDef<number>> }>>): { readonly a: ArgInput<string>; readonly b?: ArgInput<number> } => v;
```

Mapped type turning a [`StructContract`](#structcontract) into the step argument object expected when calling a [`Check`](#check), action, or [`emit`](spec-core.md#emit), preserving required versus optional keys. See [Contract](../learn/02-protocols-and-needs.md#contract).

### `AuthClass`

```ts
import type { AnyCheck, AnyRole, AuthClass, DelegationInput, NonEmpty } from "telar/spec";
export const check = <N extends string>(v: AuthClass<N>): { readonly kind: "class"; readonly name: N; readonly authorized: NonEmpty<AnyRole>; readonly delegatedWhenAway?: readonly DelegationInput[]; readonly requires: readonly AnyCheck[]; readonly admitsImpossible: boolean; readonly guide?: string } => v;
```

Frozen authorization class AST returned by [`defineClass`](spec-core.md#defineclass), naming `authorized` roles, optional `delegatedWhenAway` delegations, required `requires` checks, `admitsImpossible`, and optional `guide`. See [Class](../learn/02-protocols-and-needs.md#class) and [Authorization](../learn/02-protocols-and-needs.md#authorization).

### `BoundByFieldInput`

```ts
import type { BoundByFieldInput, FieldRef } from "telar/spec";
export const check = (v: BoundByFieldInput): { readonly field: string | FieldRef; readonly values: Readonly<Record<string, number>> } => v;
```

Per-field bound override inside [`BoundSpecInput`](#boundspecinput) for [`bound`](spec-core.md#bound), mapping values of case `field` to positive integer limits. See [Bound](../learn/02-protocols-and-needs.md#bound).

### `BoundSpecInput`

```ts
import type { AnyRole, BoundByFieldInput, BoundSpecInput, Guide } from "telar/spec";
export const check = (v: BoundSpecInput): { readonly max: number; readonly byField?: BoundByFieldInput; readonly onLimit: AnyRole; readonly guide?: Guide } => v;
```

Definition object passed to [`bound`](spec-core.md#bound), setting the default positive `max` count, optional [`BoundByFieldInput`](#boundbyfieldinput) `byField` map, `onLimit` role, and optional [`Guide`](#guide). See [Bound](../learn/02-protocols-and-needs.md#bound).

### `Check`

```ts
import type { AnyStructContract, ArgsForContract, Check, CheckNeedNode, CheckObserveDecl } from "telar/spec";
export const check = <Id extends string, In extends AnyStructContract>(v: Check<Id, In>): { readonly kind: "check"; readonly id: Id; readonly input: In; readonly evaluator?: string; readonly observe?: CheckObserveDecl; readonly guide?: string; (args: ArgsForContract<In>): CheckNeedNode } => v;
```

Frozen callable check handle returned by [`check`](spec-core.md#check); invoking it with typed [`ArgsForContract`](#argsforcontract) arguments produces a [`CheckNeedNode`](#checkneednode). See [Check](../learn/02-protocols-and-needs.md#check).

### `CheckNeedNode`

```ts
import type { AnyCheck, CheckNeedNode } from "telar/spec";
export const check = (v: CheckNeedNode): { readonly kind: "check-need"; readonly check: AnyCheck; readonly args: Readonly<Record<string, unknown>>; readonly expect?: boolean; readonly guide?: string } => v;
```

Check-need AST returned by calling a [`Check`](#check) handle or negated with [`checkFailed`](spec-core.md#checkfailed) (`expect: false`). See [Check](../learn/02-protocols-and-needs.md#check).

### `DelegationInput`

```ts
import type { AnyRole, DelegationInput } from "telar/spec";
export const check = (v: DelegationInput): { readonly role: AnyRole; readonly for: AnyRole } => v;
```

Away-delegation entry inside [`defineClass`](spec-core.md#defineclass) (`delegatedWhenAway`), allowing `role` to act on behalf of `for` when `for` is away. See [Class](../learn/02-protocols-and-needs.md#class) and [Authorization](../learn/02-protocols-and-needs.md#authorization).

### `InlineBound`

```ts
import type { BoundSpecInput, InlineBound } from "telar/spec";
export const check = (v: InlineBound): { readonly kind: "inline-bound"; readonly spec: BoundSpecInput } => v;
```

Single-step bound AST returned by `bound(def)` in [`bound`](spec-core.md#bound) and passed to [`step`](spec-core.md#step) via [`StepBoundInput`](#stepboundinput). See [Bound](../learn/02-protocols-and-needs.md#bound).

### `MessageArgRef`

```ts
import type { MessageArgRef, MessageFieldName } from "telar/spec";
export const check = (v: MessageArgRef): { readonly kind: "message-arg"; readonly field: MessageFieldName } => v;
```

Reference to a field of a missed message (`"id" | "kind" | "toRole" | "case"`), exposed as `msg.id`, `msg.kind`, `msg.toRole`, and `msg.case` on [`msg`](spec-core.md#msg). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `MessageKind`

```ts
import type { AckDef, AnyStructContract, Guide, MessageKind } from "telar/spec";
export const check = <N extends string, P extends AnyStructContract>(v: MessageKind<N, P>): { readonly kind: "message-kind"; readonly name: N; readonly payload: P; readonly template: Guide; readonly ack: AckDef } => v;
```

Frozen message declaration AST returned by [`message`](spec-core.md#message), binding `name`, struct `payload` contract, [`Guide`](#guide) `template`, and [`AckDef`](#ackdef) policy. See [Message](../learn/03-roles-seats-and-views.md#message).

### `MissActionDef`

```ts
import type { AnyRole, MissActionDef, MissArgInput, ProtocolTarget } from "telar/spec";
export const check = (v: MissActionDef): { readonly kind: "redeliver" } | { readonly kind: "open-on-miss"; readonly protocol: ProtocolTarget; readonly forRole: AnyRole; readonly data: Readonly<Record<string, MissArgInput>> } => v;
```

Action run when an acknowledgment deadline is missed, constructed by [`redeliver`](spec-core.md#redeliver) or [`openOnMiss`](spec-core.md#openonmiss) for [`ack`](spec-core.md#ack) `onMiss` lists. See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `MissArgInput`

```ts
import type { JsonValue, LiteralRef, MessageArgRef, MissArgInput } from "telar/spec";
export const check = (v: MissArgInput): MessageArgRef | LiteralRef | JsonValue => v;
```

Allowed value in the `data` map of [`openOnMiss`](spec-core.md#openonmiss): a [`MessageArgRef`](#messageargref) from [`msg`](spec-core.md#msg), a [`LiteralRef`](#literalref), or a plain JSON value. See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `NamedBound`

```ts
import type { BoundSpecInput, NamedBound } from "telar/spec";
export const check = <N extends string>(v: NamedBound<N>): { readonly kind: "named-bound"; readonly name: N; readonly spec: BoundSpecInput } => v;
```

Shared bound AST returned by `bound(name, def)` in [`bound`](spec-core.md#bound) so multiple steps in one protocol share one counter. See [Bound](../learn/02-protocols-and-needs.md#bound).

### `ProtocolTarget`

```ts
import type { AnyProtocol, AnyProtocolRef, ProtocolTarget } from "telar/spec";
export const check = (a: AnyProtocol, b: AnyProtocolRef): readonly [ProtocolTarget, ProtocolTarget] => [a, b];
```

Minimal target shape (`{ kind: "protocol" | "protocol-ref", name }`) satisfied by both [`Protocol`](#protocol) and [`ProtocolRef`](#protocolref) in [`openChild`](spec-core.md#openchild), [`childrenEnded`](spec-core.md#childrenended), and [`openOnMiss`](spec-core.md#openonmiss). See [Protocol](../learn/01-why-telar.md#protocol).

### `Role`

```ts
import type { BriefPiece, Role, SeatLabelsDef, ViewKind } from "telar/spec";
export const check = <N extends string, L extends SeatLabelsDef>(v: Role<N, L>): { readonly kind: "role"; readonly name: N; readonly view: ViewKind; readonly includePredecessor?: boolean; readonly seatLabels?: L; readonly guide?: string; readonly brief?: readonly BriefPiece[] } => v;
```

Frozen role AST returned by [`role`](spec-core.md#role), carrying `name`, default `view`, optional `includePredecessor`, `seatLabels`, `guide`, and default `brief` pieces. See [Role](../learn/02-protocols-and-needs.md#role) and [View](../learn/03-roles-seats-and-views.md#view).

### `RoleBriefOverride`

```ts
import type { AnyRole, BriefPiece, RoleBriefOverride } from "telar/spec";
export const check = (v: RoleBriefOverride): { readonly kind: "role-brief"; readonly role: AnyRole; readonly pieces: readonly BriefPiece[] } => v;
```

Per-protocol brief override AST returned by [`roleBrief`](spec-core.md#rolebrief) for `protocol(..., { roleBriefs })`. See [Role](../learn/02-protocols-and-needs.md#role) and [View](../learn/03-roles-seats-and-views.md#view).

### `RoleViewOverride`

```ts
import type { AnyRole, RoleViewOverride, ViewKind } from "telar/spec";
export const check = (v: RoleViewOverride): { readonly kind: "role-view"; readonly role: AnyRole; readonly view: ViewKind; readonly includePredecessor?: boolean } => v;
```

Per-protocol view override AST returned by [`roleView`](spec-core.md#roleview) for `protocol(..., { roleViews })`. See [View](../learn/03-roles-seats-and-views.md#view).

### `SeatLabelsDef`

```ts
import type { NonEmpty, SeatLabelsDef } from "telar/spec";
export const check = (v: SeatLabelsDef): Readonly<Record<string, NonEmpty<string>>> => v;
```

Map from label key to non-empty allowed label values passed as `seatLabels` to [`role`](spec-core.md#role) and constrained by [`SeatLabelReq`](#seatlabelreq). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `StepBoundInput`

```ts
import type { AnyNamedBound, InlineBound, StepBoundInput } from "telar/spec";
export const check = (v: StepBoundInput): InlineBound | AnyNamedBound => v;
```

Union of [`InlineBound`](#inlinebound) and [`AnyNamedBound`](#anynamedbound) accepted by the `bound` option of [`step`](spec-core.md#step). See [Bound](../learn/02-protocols-and-needs.md#bound).

## Protocols and steps

### `AnswerNeedOpts`

```ts
import type { AnswerNeedOpts, Guide, NonEmpty, SeatLabelReq } from "telar/spec";
export const check = (v: AnswerNeedOpts<"Go" | "Stop", { readonly kind: readonly ["human"] }>): { readonly variants?: NonEmpty<"Go" | "Stop">; readonly seatLabel?: SeatLabelReq<{ readonly kind: readonly ["human"] }>; readonly guide?: Guide } => v;
```

Options object accepted as the third argument to [`answer`](spec-core.md#answer), allowing variant filtering, [`SeatLabelReq`](#seatlabelreq) label constraints, and an optional [`Guide`](#guide). See [Answer](../learn/02-protocols-and-needs.md#answer).

### `AnyProtocol`

```ts
import type { AnyProtocol, Protocol } from "telar/spec";
export const check = (v: Protocol): AnyProtocol => v;
```

Erased alias for [`Protocol`](#protocol) with arbitrary name, state set, and data shape, used in [`InstallationInput`](#installationinput) and [`Installation`](#installation). See [Protocol](../learn/01-why-telar.md#protocol).

### `AnyProtocolRef`

```ts
import type { AnyProtocolRef, ProtocolRef } from "telar/spec";
export const check = (v: ProtocolRef): AnyProtocolRef => v;
```

Erased alias for [`ProtocolRef`](#protocolref) with arbitrary name and state sets. See [Protocol](../learn/01-why-telar.md#protocol).

### `AnyStep`

```ts
import type { AnyStep, Step } from "telar/spec";
export const check = (v: Step): AnyStep => v;
```

Erased alias for [`Step`](#step) with arbitrary name and endpoint states, stored in [`Protocol`](#protocol)`.steps`. See [Step](../learn/01-why-telar.md#step).

### `ChildFilterInput`

```ts
import type { ChildFilterInput, FieldRef } from "telar/spec";
export const check = (v: ChildFilterInput): { readonly childField: string | FieldRef; readonly parentField: string | FieldRef } => v;
```

Equality filter (`where`) for [`childrenEnded`](spec-core.md#childrenended), [`childrenIn`](spec-core.md#childrenin), and [`childrenEndedIn`](spec-core.md#childrenendedin), matching `childField` on each child case to `parentField` on the parent case. See [Need](../learn/02-protocols-and-needs.md#need).

### `Effect`

```ts
import type { Effect } from "telar/spec";
export const check = (v: Effect): "call-action-effect" | "record-data-effect" | "open-child-effect" | "emit-message-effect" => v.kind;
```

Discriminated union of step effects (`"call-action-effect" | "record-data-effect" | "open-child-effect" | "emit-message-effect"`) produced by actions, [`set`](spec-core.md#set), [`append`](spec-core.md#append), [`openChild`](spec-core.md#openchild), and [`emit`](spec-core.md#emit). See [Effect](../learn/02-protocols-and-needs.md#effect).

### `FieldHandlesOfProtocolData`

```ts
import type { FieldHandlesOfProtocolData, FieldRef, TypeDef } from "telar/spec";
export const check = (v: FieldHandlesOfProtocolData<{ readonly title: TypeDef<string> }>): { readonly title: FieldRef<"title", string> } => v;
```

Conditional type resolving typed [`FieldRef`](#fieldref) handles passed to the `guide` callback of [`protocol`](spec-core.md#protocol) from a [`FieldTable`](#fieldtable), [`StructContract`](#structcontract), or [`FieldSchemaMap`](#fieldschemamap). See [Protocol](../learn/01-why-telar.md#protocol).

### `Need`

```ts
import type { Need } from "telar/spec";
export const check = (v: Need): "check-need" | "answer-need" | "auth-need" | "auth-from-field-need" | "children-need" | "message-need" | "bound-reached-need" | "cases-ended-need" | "any-need" => v.kind;
```

Discriminated union of all step-need ASTs (`"check-need"`, `"answer-need"`, `"auth-need"`, `"auth-from-field-need"`, `"children-need"`, `"message-need"`, `"bound-reached-need"`, `"cases-ended-need"`, `"any-need"`), constructed by the need helpers in [Spec core](spec-core.md#protocols-steps-needs-and-effects). See [Need](../learn/02-protocols-and-needs.md#need).

### `Protocol`

```ts
import type { AnyStep, BriefPiece, NonEmpty, Protocol, ProtocolAckOverride, ProtocolDataInput, ProtocolTarget, RoleBriefOverride, RoleViewOverride } from "telar/spec";
export const check = <N extends string, S extends string, F extends string, D extends ProtocolDataInput>(v: Protocol<N, S, F, D>): { readonly kind: "protocol"; readonly name: N; readonly states: readonly [S, S, ...S[]]; readonly start: S; readonly final: NonEmpty<F>; readonly data: D; readonly roleViews: readonly RoleViewOverride[]; readonly brief?: readonly BriefPiece[]; readonly roleBriefs: readonly RoleBriefOverride[]; readonly children: readonly ProtocolTarget[]; readonly acks: readonly ProtocolAckOverride[]; readonly steps: NonEmpty<AnyStep> } => v;
```

Frozen protocol AST returned by [`protocol`](spec-core.md#protocol), recording states, start/final/standing sets, case `data`, predecessor linkage, view/brief/ack overrides, child targets, and `steps`. See [Protocol](../learn/01-why-telar.md#protocol).

### `ProtocolAckOverride`

```ts
import type { AckDef, AnyMessageKind, ProtocolAckOverride } from "telar/spec";
export const check = (v: ProtocolAckOverride): { readonly message: AnyMessageKind; readonly ack: AckDef } => v;
```

Per-protocol override of a [`MessageKind`](#messagekind)'s [`AckDef`](#ackdef) policy, passed in the `acks` array of [`protocol`](spec-core.md#protocol). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `ProtocolDataInput`

```ts
import type { AnyContract, FieldSchemaMap, FieldTable, ProtocolDataInput } from "telar/spec";
export const check = (v: ProtocolDataInput): FieldTable | AnyContract | FieldSchemaMap => v;
```

Accepted shapes for the `data` property of [`protocol`](spec-core.md#protocol): a [`FieldTable`](#fieldtable) from [`fields`](spec-schema.md#fields), a named [`Contract`](#contract), or an inline [`FieldSchemaMap`](#fieldschemamap). See [Protocol](../learn/01-why-telar.md#protocol) and [Schema](../learn/02-protocols-and-needs.md#schema).

### `ProtocolRef`

```ts
import type { ProtocolRef } from "telar/spec";
export const check = <N extends string, S extends string, F extends S>(v: ProtocolRef<N, S, F>): { readonly kind: "protocol-ref"; readonly name: N; readonly states?: readonly S[]; readonly final?: readonly F[]; readonly standing?: readonly S[] } => v;
```

Frozen forward reference AST returned by [`protocolRef`](spec-core.md#protocolref), carrying `name` and optional `states`, `final`, and `standing` sets for mutually recursive protocols. See [Protocol](../learn/01-why-telar.md#protocol).

### `SeatLabelReq`

```ts
import type { NonEmpty, SeatLabelReq } from "telar/spec";
export const check = (v: SeatLabelReq<{ readonly tier: readonly ["a", "b"] }>): { readonly key: "tier"; readonly values: NonEmpty<"a" | "b"> } => v;
```

Type-checked `{ key, values }` label requirement derived from a role's [`SeatLabelsDef`](#seatlabelsdef), used inside [`AnswerNeedOpts`](#answerneedopts) for [`answer`](spec-core.md#answer). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `Step`

```ts
import type { Effect, Need, Step, StepBoundInput } from "telar/spec";
export const check = <N extends string, From extends string, To extends string>(v: Step<N, From, To>): { readonly kind: "step"; readonly name: N; readonly from: From; readonly to: To; readonly needs: readonly Need[]; readonly then: readonly Effect[]; readonly bound?: StepBoundInput; readonly optional?: true; readonly guide?: string } => v;
```

Frozen transition AST returned by [`step`](spec-core.md#step), connecting `from` to `to` with `needs`, `then` effects, optional [`StepBoundInput`](#stepboundinput), `optional: true`, and `guide`. See [Step](../learn/01-why-telar.md#step).

## Schemas and contracts

### `AnnotationsInput`

```ts
import type { AnnotationsInput, Audience, Guide, JsonValue } from "telar/spec";
export const check = (v: AnnotationsInput): { readonly description?: string; readonly examples?: readonly JsonValue[]; readonly audience?: Audience; readonly guide?: Guide } => v;
```

Shared metadata options accepted by every [`t`](spec-schema.md#t) schema builder except `t.optional`: optional `description`, `examples`, `audience`, and [`Guide`](#guide). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `AnyContract`

```ts
import type { AnyContract, AnyTypeDef } from "telar/spec";
export const check = (v: AnyContract): { readonly kind: "contract"; readonly name: string; readonly schema: AnyTypeDef } => v;
```

Erased contract AST satisfied by any [`Contract`](#contract) or [`StructContract`](#structcontract), used where a builder accepts any named contract. See [Contract](../learn/02-protocols-and-needs.md#contract).

### `AnyFieldSchemaEntry`

```ts
import type { AnyFieldSchemaEntry, AnyTypeDef, OptionalType } from "telar/spec";
export const check = (v: AnyFieldSchemaEntry): AnyTypeDef | OptionalType => v;
```

One field value inside a [`FieldSchemaMap`](#fieldschemamap): either a required [`AnyTypeDef`](#anytypedef) or an [`OptionalType`](#optionaltype) from `t.optional(...)`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `AnyStructContract`

```ts
import type { AnyStructContract, StructContract } from "telar/spec";
export const check = (v: StructContract): AnyStructContract => v;
```

Erased alias for [`StructContract`](#structcontract), required where a contract must be a struct (such as check inputs, action inputs, and message payloads). See [Contract](../learn/02-protocols-and-needs.md#contract).

### `AnyStructType`

```ts
import type { AnyStructType, FieldSchemaMap } from "telar/spec";
export const check = (v: AnyStructType): { readonly kind: "type"; readonly shapeKind: "struct"; readonly fields: FieldSchemaMap } => v;
```

Erased struct schema AST satisfied by any [`StructType`](#structtype) returned by `t.struct(...)` on [`t`](spec-schema.md#t). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `AnyTaggedStruct`

```ts
import type { AnyTaggedStruct, FieldSchemaMap } from "telar/spec";
export const check = (v: AnyTaggedStruct): { readonly kind: "type"; readonly shapeKind: "tagged"; readonly tagKey: string; readonly tagValue: string; readonly fields: FieldSchemaMap } => v;
```

Erased tagged-struct schema AST satisfied by any [`TaggedStructType`](#taggedstructtype) returned by `t.tagged(...)` on [`t`](spec-schema.md#t). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `AnyTypeDef`

```ts
import type { AnyContract, AnyTypeDef, TypeDef } from "telar/spec";
export const check = (a: TypeDef, b: AnyContract): readonly [AnyTypeDef, AnyTypeDef] => [a, b];
```

Erased schema AST accepted anywhere a type definition is required (either a [`TypeDef`](#typedef) from [`t`](spec-schema.md#t) or an [`AnyContract`](#anycontract) from [`contract`](spec-schema.md#contract)). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `AnyUnionType`

```ts
import type { AnyStructType, AnyUnionType } from "telar/spec";
export const check = (v: AnyUnionType): { readonly kind: "type"; readonly shapeKind: "union"; readonly tagKey: string; readonly variants: Readonly<Record<string, AnyStructType>> } => v;
```

Erased union schema AST satisfied by [`UnionType`](#uniontype) and [`FlattenedUnionType`](#flatteneduniontype) from `t.union(...)` and `t.unionOf(...)` on [`t`](spec-schema.md#t). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `ArrayOpts`

```ts
import type { AnnotationsInput, ArrayOpts } from "telar/spec";
export const check = (v: ArrayOpts<true>): AnnotationsInput & { readonly nonEmpty?: true } => v;
```

Options accepted by `t.array(item, opts?)` on [`t`](spec-schema.md#t), extending [`AnnotationsInput`](#annotationsinput) with optional `nonEmpty`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `BooleanOpts`

```ts
import type { AnnotationsInput, BooleanOpts } from "telar/spec";
export const check = (v: BooleanOpts<"Flag">): AnnotationsInput & { readonly brand?: "Flag" } => v;
```

Options accepted by `t.boolean(opts?)` on [`t`](spec-schema.md#t), extending [`AnnotationsInput`](#annotationsinput) with an optional nominal `brand`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `Brand`

```ts
import type { Brand } from "telar/spec";
export const check = (v: Brand<string, "Sha">): string => v;
```

Nominal branding helper intersecting primitive `T` with a unique symbol tag for brand name `B`, returned inside `TypeDef` by branded [`t`](spec-schema.md#t) builders. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `CaseRef`

```ts
import type { Brand, CaseRef } from "telar/spec";
export const check = (v: CaseRef): Brand<string, "CaseRef"> => v;
```

Branded string type (`Brand<string, "CaseRef">`) carried by the [`caseRef`](spec-schema.md#caseref) schema for references to another case id. See [Ref](../learn/02-protocols-and-needs.md#ref).

### `Contract`

```ts
import type { AnyTypeDef, Contract } from "telar/spec";
export const check = <N extends string, S extends AnyTypeDef>(v: Contract<N, S>): { readonly kind: "contract"; readonly name: N; readonly schema: S } => v;
```

Frozen named contract AST returned by `contract(name, schema)` in [`contract`](spec-schema.md#contract), preserving `name`, `schema`, inferred value type `T`, and union variant names `V`. See [Contract](../learn/02-protocols-and-needs.md#contract).

### `FieldHandlesOf`

```ts
import type { FieldHandlesOf, FieldRef, OptionalType, TypeDef } from "telar/spec";
export const check = (v: FieldHandlesOf<{ a: TypeDef<string>; b: OptionalType<TypeDef<number>> }>): { readonly a: FieldRef<"a", string>; readonly b: FieldRef<"b", number | undefined> } => v;
```

Mapped type producing typed [`FieldRef`](#fieldref) handles for every key of a [`FieldSchemaMap`](#fieldschemamap), exposed on [`StructContract`](#structcontract)`.fields` and struct `guide` callbacks. See [Contract](../learn/02-protocols-and-needs.md#contract).

### `FieldSchemaMap`

```ts
import type { AnyFieldSchemaEntry, FieldSchemaMap } from "telar/spec";
export const check = (v: FieldSchemaMap): Readonly<Record<string, AnyFieldSchemaEntry>> => v;
```

Readonly record mapping field names to [`AnyFieldSchemaEntry`](#anyfieldschemaentry) schemas, accepted by `t.struct`, `t.tagged`, `t.union`, and [`contract`](spec-schema.md#contract). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `FlattenedUnionType`

```ts
import type { AnyStructType, FlattenedUnionType, TypeDef } from "telar/spec";
export const check = (v: FlattenedUnionType<"A" | "B", { readonly _tag: "A" } | { readonly _tag: "B" }>): TypeDef<{ readonly _tag: "A" } | { readonly _tag: "B" }> & { readonly shapeKind: "union"; readonly tagKey: string; readonly variants: Readonly<Record<string, AnyStructType>> } => v;
```

Union schema AST returned by `t.unionOf(members, opts?)` on [`t`](spec-schema.md#t), flattening member variants into one discriminated union while tracking variant tags `Variants` and inferred union `Value`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `Infer`

```ts
import type { Infer, OptionalType, TypeDef } from "telar/spec";
export const check = (a: Infer<TypeDef<number>>, b: Infer<OptionalType<TypeDef<string>>>): readonly [number, string | undefined] => [a, b];
```

Type-level extractor returning the TypeScript value type of a [`TypeDef`](#typedef), [`Contract`](#contract), or [`OptionalType`](#optionaltype) (including `undefined` for optional schemas). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `InferStruct`

```ts
import type { InferStruct, OptionalType, TypeDef } from "telar/spec";
export const check = (v: InferStruct<{ id: TypeDef<string>; note: OptionalType<TypeDef<string>> }>): { readonly id: string; readonly note?: string } => v;
```

Type-level extractor mapping a [`FieldSchemaMap`](#fieldschemamap) to its readonly object type with required and optional properties separated. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `NumberOpts`

```ts
import type { AnnotationsInput, NumberOpts } from "telar/spec";
export const check = (v: NumberOpts<"Count">): AnnotationsInput & { readonly brand?: "Count"; readonly integer?: boolean; readonly min?: number; readonly max?: number; readonly exclusiveMin?: number; readonly exclusiveMax?: number } => v;
```

Options accepted by `t.number(opts?)` (and without `integer` by `t.int(opts?)`) on [`t`](spec-schema.md#t). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `OptionalType`

```ts
import type { AnyTypeDef, OptionalType } from "telar/spec";
export const check = <S extends AnyTypeDef>(v: OptionalType<S>): { readonly kind: "optional"; readonly inner: S } => v;
```

Frozen wrapper AST returned by `t.optional(schema)` on [`t`](spec-schema.md#t) marking a struct or protocol field optional. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StringOpts`

```ts
import type { AnnotationsInput, StringOpts } from "telar/spec";
export const check = (v: StringOpts<"Id">): AnnotationsInput & { readonly brand?: "Id"; readonly nonEmpty?: boolean; readonly maxLength?: number; readonly validator?: string } => v;
```

Options accepted by `t.string(opts?)` on [`t`](spec-schema.md#t), extending [`AnnotationsInput`](#annotationsinput) with `brand`, `nonEmpty`, `maxLength`, and `validator`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StructContract`

```ts
import type { Contract, FieldHandlesOf, FieldSchemaMap, InferStruct, StructContract, StructType } from "telar/spec";
export const check = <N extends string, F extends FieldSchemaMap>(v: StructContract<N, F>): Contract<N, StructType<F>, InferStruct<F>> & { readonly fields: FieldHandlesOf<F>; field<K extends keyof F & string>(name: K): FieldHandlesOf<F>[K] } => v;
```

Frozen struct contract AST returned by `contract(name, fields, opts?)` in [`contract`](spec-schema.md#contract), adding `.fields` ([`FieldHandlesOf`](#fieldhandlesof)) and `.field(key)` to [`Contract`](#contract). See [Contract](../learn/02-protocols-and-needs.md#contract).

### `StructGuideOpts`

```ts
import type { FieldHandlesOf, Guide, StructGuideOpts, StructOpts, TypeDef } from "telar/spec";
export const check = (v: StructGuideOpts<{ a: TypeDef<string> }>): Omit<StructOpts, "guide"> & { readonly guide?: Guide | ((fields: FieldHandlesOf<{ a: TypeDef<string> }>) => Guide) } => v;
```

Options accepted by `t.struct(fields, opts?)` on [`t`](spec-schema.md#t) and `contract(name, fields, opts?)` in [`contract`](spec-schema.md#contract), allowing `guide` as a [`Guide`](#guide) or a callback over [`FieldHandlesOf`](#fieldhandlesof). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StructOpts`

```ts
import type { AnnotationsInput, StructOpts } from "telar/spec";
export const check = (v: StructOpts): AnnotationsInput & { readonly validator?: string } => v;
```

Base options for struct schemas extending [`AnnotationsInput`](#annotationsinput) with an optional `validator` id (`<namespace>/<name>/<version>`). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StructType`

```ts
import type { FieldSchemaMap, InferStruct, StructType, TypeDef } from "telar/spec";
export const check = <F extends FieldSchemaMap>(v: StructType<F>): TypeDef<InferStruct<F>> & { readonly shapeKind: "struct"; readonly fields: F } => v;
```

Frozen struct schema AST returned by `t.struct(fields, opts?)` on [`t`](spec-schema.md#t), carrying `fields` and inferring [`InferStruct`](#inferstruct)`<F>`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `TaggedGuideOpts`

```ts
import type { FieldHandlesOf, Guide, TaggedGuideOpts, TaggedOpts, TypeDef } from "telar/spec";
export const check = (v: TaggedGuideOpts<{ a: TypeDef<string> }, "kind">): Omit<TaggedOpts, "guide" | "tag"> & { readonly tag?: "kind"; readonly guide?: Guide | ((fields: FieldHandlesOf<{ a: TypeDef<string> }>) => Guide) } => v;
```

Options accepted by `t.tagged(tagValue, fields, opts?)` on [`t`](spec-schema.md#t), specifying optional discriminant key `tag` (default `"_tag"`) and `guide` value or callback. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `TaggedOpts`

```ts
import type { StructOpts, TaggedOpts } from "telar/spec";
export const check = (v: TaggedOpts): StructOpts & { readonly tag?: string } => v;
```

Base options for tagged struct schemas extending [`StructOpts`](#structopts) with optional discriminant key `tag`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `TaggedStructType`

```ts
import type { FieldSchemaMap, InferStruct, TaggedStructType, TypeDef } from "telar/spec";
export const check = <Tag extends string, F extends FieldSchemaMap>(v: TaggedStructType<Tag, F, "_tag">): TypeDef<InferStruct<F> & { readonly _tag: Tag }> & { readonly shapeKind: "tagged"; readonly tagKey: "_tag"; readonly tagValue: Tag; readonly fields: F } => v;
```

Frozen tagged-struct schema AST returned by `t.tagged(tagValue, fields, opts?)` on [`t`](spec-schema.md#t), injecting literal `[tagKey]: tagValue` into the inferred struct type. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `TypeDef`

```ts
import type { Infer, TypeDef } from "telar/spec";
export const check = (v: TypeDef<string>, x: Infer<TypeDef<string>>): readonly [{ readonly kind: "type" }, string] => [v, x];
```

Frozen schema AST returned by [`t`](spec-schema.md#t) builders, carrying a phantom TypeScript value type `T` extracted by [`Infer`](#infer). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `UnionMemberInput`

```ts
import type { AnyTaggedStruct, AnyUnionType, Contract, UnionMemberInput } from "telar/spec";
export const check = (v: UnionMemberInput): AnyTaggedStruct | AnyUnionType | Contract<string, AnyTaggedStruct, unknown, unknown> | Contract<string, AnyUnionType, unknown, unknown> => v;
```

Member schema accepted in the non-empty tuple passed to `t.unionOf(members, opts?)` on [`t`](spec-schema.md#t): a tagged struct, a union, or a contract wrapping either. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `UnionOpts`

```ts
import type { AnnotationsInput, UnionOpts } from "telar/spec";
export const check = (v: UnionOpts): AnnotationsInput & { readonly tag?: string } => v;
```

Options accepted by `t.union` and `t.unionOf` on [`t`](spec-schema.md#t), extending [`AnnotationsInput`](#annotationsinput) with optional discriminant key `tag` (default `"_tag"`). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `UnionType`

```ts
import type { AnyStructType, TypeDef, UnionType } from "telar/spec";
export const check = (v: UnionType<{ ok: { v: TypeDef<string> } }, "_tag">): TypeDef<{ readonly _tag: "ok"; readonly v: string }> & { readonly shapeKind: "union"; readonly tagKey: "_tag"; readonly variants: Readonly<Record<string, AnyStructType>> } => v;
```

Frozen discriminated-union schema AST returned by `t.union(variants, opts?)` on [`t`](spec-schema.md#t), preserving variant names for [`VariantsOf`](#variantsof). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `VariantsOf`

```ts
import { contract, t, type VariantsOf } from "telar/spec";
const decision = contract("r", t.union({ Go: { x: t.string() }, Stop: {} }));
const singleEmpty = contract("empty", t.tagged("Go", {}));
const singleWithFields = contract("single", t.tagged("Go", { x: t.string() }));
const rawTagged = t.tagged("Go", {});
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const checkUnion: Eq<VariantsOf<typeof decision>, "Go" | "Stop"> = true;
export const assigned: VariantsOf<typeof decision> = "Go";
export const checkSingleEmpty: Eq<VariantsOf<typeof singleEmpty>, "Go"> = true;
export const checkSingleWithFields: Eq<VariantsOf<typeof singleWithFields>, never> = true;
export const checkRawTagged: Eq<VariantsOf<typeof rawTagged>, never> = true;
```

Type-level extractor returning the union of variant tag names carried by a `t.union`/`t.unionOf` schema ([`UnionType`](#uniontype), [`FlattenedUnionType`](#flatteneduniontype)) or a [`Contract`](#contract) whose fourth `V` type parameter is populated, used to type-check [`answer`](spec-core.md#answer) variant filters. [`contract`](spec-schema.md#contract) populates `V` for unions (such as `contract("r", t.union(...))`) and for single tagged schemas matching `TaggedStructType<Tag, FieldSchemaMap, string>` (such as `contract("empty", t.tagged("Go", {}))`, yielding `"Go"` — when a single tagged schema carries fields whose value types are not assignable to the tag literal, such as `contract("single", t.tagged("Go", { x: t.string() }))`, that conditional check fails and `V` falls back to `never` unless annotated explicitly on [`Contract`](#contract)). A raw `t.tagged(...)` schema ([`TaggedStructType`](#taggedstructtype)) does not carry the internal variant symbol, so `VariantsOf` evaluates to `never`; similarly, `Contract<Name, S>` without its fourth `V` type parameter defaults `V` to `never`. See [Contract](../learn/02-protocols-and-needs.md#contract).

## Case fields and value refs

### `AnswerRef`

```ts
import type { AnswerRef } from "telar/spec";
export const check = (v: AnswerRef<string>): { readonly kind: "answer-ref"; readonly name: string } => v;
```

Frozen authoring reference `{ kind: "answer-ref", name }` for field `name` of the step's paying answer; see [`fromAnswer`](spec-schema.md#fromanswer) for the constructor and compiled wire mapping. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `AnyArgRef`

```ts
import type { AnswerRef, AnyArgRef, CauseRef, FieldRef, LiteralRef, SeatRef } from "telar/spec";
export const check = (v: AnyArgRef): FieldRef | AnswerRef | SeatRef | CauseRef | LiteralRef => v;
```

Union of all five authoring value-ref ASTs ([`FieldRef`](#fieldref), [`AnswerRef`](#answerref), [`SeatRef`](#seatref), [`CauseRef`](#causeref), [`LiteralRef`](#literalref)) lowered into compiled wire `ArgValue` expressions by [`compile`](spec-core.md#compile). See [Effect](../learn/02-protocols-and-needs.md#effect).

### `ArgInput`

```ts
import type { AnswerRef, ArgInput, CauseRef, FieldRef, LiteralRef, SeatRef } from "telar/spec";
export const check = (a: FieldRef<string, string | undefined>, b: AnswerRef, c: SeatRef, d: CauseRef, e: LiteralRef<number>): readonly ArgInput<string>[] => [a, b, c, d, e, "ok"];
```

Value accepted for one check, action, message, or effect argument of type `T`. TypeScript constrains only [`FieldRef`](#fieldref) (`FieldRef<string, T>` or `FieldRef<string, T | undefined>`) and the direct JSON branch (`NonNullable<T>` only when `NonNullable<T> extends JsonValue`, rejecting a direct `null` even for `ArgInput<string | null>`). Bare [`AnswerRef`](#answerref), [`SeatRef`](#seatref), [`CauseRef`](#causeref), and [`LiteralRef`](#literalref) are unconstrained by `T` at compile time (for example `literal(42)` or `literal(null)` is accepted as `ArgInput<string>`), regardless of what the resolved argument must satisfy at runtime. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `ArgMapInput`

```ts
import type { ArgInput, ArgMapInput } from "telar/spec";
export const check = (v: ArgMapInput<{ readonly repo: string; readonly count: number }>): { readonly repo: ArgInput<string>; readonly count: ArgInput<number> } => v;
```

Mapped type wrapping every property of a record type `T` in [`ArgInput`](#arginput) for structured step arguments. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `CauseRef`

```ts
import type { CauseRef } from "telar/spec";
export const check = (v: CauseRef): { readonly kind: "cause-ref"; readonly part: "fact" } => v;
```

Frozen authoring reference `{ kind: "cause-ref", part: "fact" }` for the causing trail fact id; see [`cause`](spec-schema.md#cause) for the `cause.fact` handle and compiled wire mapping. See [Trail](../learn/01-why-telar.md#trail).

### `EngineByFieldOpts`

```ts
import type { EngineByFieldOpts, FieldRef, JsonValue } from "telar/spec";
export const check = (v: EngineByFieldOpts): { readonly field: string | FieldRef; readonly values: Readonly<Record<string, JsonValue>>; readonly default: JsonValue } => v;
```

Options accepted by `engine.byField(schema, opts)` on [`engine`](spec-schema.md#engine), mapping another open-data `field`'s string values to initial JSON values with a fallback `default`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `EngineDigestOpts`

```ts
import type { EngineDigestOpts } from "telar/spec";
export const check = (v: EngineDigestOpts): { readonly allowFromParentEffect?: boolean } => v;
```

Options accepted by `engine.digestOf(schema, sourceField, opts?)` on [`engine`](spec-schema.md#engine), toggling `allowFromParentEffect` (default `false`). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `EngineFieldDef`

```ts
import type { AnyFieldSchemaEntry, EngineFieldDef, EngineManagedFieldPolicy } from "telar/spec";
export const check = <S extends AnyFieldSchemaEntry>(v: EngineFieldDef<S>): { readonly kind: "engine-field"; readonly schema: S; readonly policy?: EngineManagedFieldPolicy } => v;
```

Frozen engine-managed case-field wrapper returned by [`engine`](spec-schema.md#engine) (and `engine.byField`, `engine.fromPredecessor`, `engine.digestOf`) for use inside [`fields`](spec-schema.md#fields). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `EngineFieldOpts`

```ts
import type { EngineFieldOpts, JsonValue } from "telar/spec";
export const check = (v: EngineFieldOpts): { readonly default?: JsonValue; readonly allowFromParentEffect?: boolean } => v;
```

Options accepted by `engine(schema, opts?)` on [`engine`](spec-schema.md#engine), attaching an engine-managed field policy with optional `default` and `allowFromParentEffect`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `FieldRef`

```ts
import type { FieldRef } from "telar/spec";
export const check = <N extends string>(v: FieldRef<N, string>): { readonly kind: "field"; readonly name: N } => v;
```

Frozen authoring reference `{ kind: "field", name }` created by [`field`](spec-schema.md#field), [`fields`](spec-schema.md#fields), or [`contract`](spec-schema.md#contract) for case or contract field `name`; see [`field`](spec-schema.md#field) for the compiled wire mapping. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `FieldTable`

```ts
import type { EngineFieldDef, FieldRef, FieldTable, TypeDef } from "telar/spec";
export const check = (v: FieldTable<{ title: TypeDef<string>; round: EngineFieldDef<TypeDef<number>> }>): { readonly title: FieldRef<"title", string>; readonly round: FieldRef<"round", number> } => v;
```

Frozen table of typed [`FieldRef`](#fieldref) handles returned by [`fields`](spec-schema.md#fields) for a protocol's case data, preserving inferred types across required, optional, and [`EngineFieldDef`](#enginefielddef) entries. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `LiteralRef`

```ts
import type { JsonValue, LiteralRef } from "telar/spec";
export const check = <T extends JsonValue>(v: LiteralRef<T>): { readonly kind: "literal-ref"; readonly value: T } => v;
```

Frozen authoring wrapper `{ kind: "literal-ref", value }` for an explicit JSON literal (including `null` or objects carrying a ref-like `kind`); see [`literal`](spec-schema.md#literal) for the constructor and compiled wire mapping. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `ProtocolFieldEntry`

```ts
import type { AnyFieldSchemaEntry, EngineFieldDef, ProtocolFieldEntry } from "telar/spec";
export const check = (v: ProtocolFieldEntry): AnyFieldSchemaEntry | EngineFieldDef => v;
```

One entry in a [`ProtocolFieldMap`](#protocolfieldmap) passed to [`fields`](spec-schema.md#fields): either an [`AnyFieldSchemaEntry`](#anyfieldschemaentry) or an [`EngineFieldDef`](#enginefielddef). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `ProtocolFieldMap`

```ts
import type { ProtocolFieldEntry, ProtocolFieldMap } from "telar/spec";
export const check = (v: ProtocolFieldMap): Readonly<Record<string, ProtocolFieldEntry>> => v;
```

Readonly record mapping case field names to [`ProtocolFieldEntry`](#protocolfieldentry) definitions, passed to [`fields`](spec-schema.md#fields). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `RecordInput`

```ts
import type { ArgInput, RecordInput } from "telar/spec";
export const check = (a: ArgInput<{ readonly a: string }>, b: { readonly a: ArgInput<string> }): readonly RecordInput<{ readonly a: string }>[] => [a, b];
```

Value accepted by [`set`](spec-core.md#set) and [`append`](spec-core.md#append): either an [`ArgInput`](#arginput)`<T>` or, for struct targets, a field-wise object of [`ArgInput`](#arginput) entries. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `SeatRef`

```ts
import type { SeatRef } from "telar/spec";
export const check = (v: SeatRef): { readonly kind: "seat-ref"; readonly part: "id" | "role" } => v;
```

Frozen authoring reference `{ kind: "seat-ref", part: "id" | "role" }` for the acting seat's id or role; see [`seat`](spec-schema.md#seat) for the `seat.id` / `seat.role` handles and compiled wire mapping. See [Seat](../learn/03-roles-seats-and-views.md#seat).

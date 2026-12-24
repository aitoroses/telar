# Spec types

TypeScript authoring types exported by `telar/spec` for [installations](../learn/01-why-telar.md#installation), [roles](../learn/02-protocols-and-needs.md#role), [classes](../learn/02-protocols-and-needs.md#class), [checks](../learn/02-protocols-and-needs.md#check), [messages](../learn/03-roles-seats-and-views.md#message), [bounds](../learn/02-protocols-and-needs.md#bound), [protocols](../learn/01-why-telar.md#protocol), [steps](../learn/01-why-telar.md#step), [schemas](../learn/02-protocols-and-needs.md#schema), [contracts](../learn/02-protocols-and-needs.md#contract), and value refs. Value constructors live in [Spec core](spec-core.md) and [Spec schema and values](spec-schema.md).

## Installation and compilation

### `AdmissionProblem`

```ts
import type { AdmissionProblem } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AdmissionProblem, { readonly path: string; readonly message: string; readonly fix: string }> = true;
```

Configuration validation problem returned by `admit` in [`defineInstallation`](spec-core.md#defineinstallation), carrying `path`, `message`, and `fix`. See [Installation](../learn/01-why-telar.md#installation).

### `CheckWarnPowers`

```ts
import type { CheckWarnPowers, WorldNetworkRequest, WorldNetworkResponse } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CheckWarnPowers, { readonly network?: (req: WorldNetworkRequest) => WorldNetworkResponse }> = true;
```

Powers passed to `warn` in [`defineInstallation`](spec-core.md#defineinstallation): exposes optional read-only (`GET`/`HEAD`) `network` when the installation declares `capabilities: ["network"]` and the host attaches the granted network bridge during [`telar check`](cli.md#telar-check). See [Installation](../learn/01-why-telar.md#installation) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `CheckWarning`

```ts
import type { CheckWarning } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CheckWarning, { readonly path: string; readonly message: string; readonly fix: string }> = true;
```

Non-blocking configuration warning returned by `warn` in [`defineInstallation`](spec-core.md#defineinstallation) and printed by [`telar check`](cli.md#telar-check), carrying `path`, `message`, and `fix`. See [Installation](../learn/01-why-telar.md#installation).

### `ConfiguredInstallation`

```ts
import type { ConfiguredInstallation, InstallationConfigBase, TelarSpecV1 } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ConfiguredInstallation<InstallationConfigBase>, InstallationConfigBase & { readonly spec: TelarSpecV1 }> = true;
```

Result of calling `DefinedInstallation.config(settings)` from [`defineInstallation`](spec-core.md#defineinstallation): the normalized `OutputConfig` intersected with the compiled `spec: TelarSpecV1`. See [Installation](../learn/01-why-telar.md#installation).

### `DeclareFrame`

```ts
import type { DeclareFrame } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<DeclareFrame<"acme">, { readonly type: "declare"; readonly v: 1; readonly name: "acme"; readonly capabilities: readonly string[]; readonly opens: readonly string[]; readonly fills: readonly string[]; readonly wraps: readonly string[] }> = true;
```

Frozen plugin declaration frame exposed as `DefinedInstallation.declare` by [`defineInstallation`](spec-core.md#defineinstallation), advertising `name`, `capabilities`, `opens`, `fills`, and `wraps`. See [Installation](../learn/01-why-telar.md#installation).

### `DefineInstallationInput`

```ts
import type { AdmissionProblem, AnyEvaluator, AnyObserver, AnyRuntime, AnySurface, AnyUpcaster, CheckWarnPowers, CheckWarning, DefineInstallationInput, Installation, InstallationConfigBase, InstallationTest, Query, RunnableAction, Seating, TelarSpecV1, View } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<DefineInstallationInput<"acme", InstallationConfigBase>, { readonly name: "acme"; readonly config?: (settings: InstallationConfigBase) => InstallationConfigBase; readonly spec: (config: InstallationConfigBase) => Installation | TelarSpecV1; readonly pack?: (config: InstallationConfigBase, spec: TelarSpecV1) => readonly unknown[]; readonly test?: (config: InstallationConfigBase, spec: TelarSpecV1) => Iterable<InstallationTest>; readonly admit?: (config: InstallationConfigBase) => readonly AdmissionProblem[]; readonly warn?: (config: InstallationConfigBase, powers: CheckWarnPowers) => readonly CheckWarning[]; readonly fills?: Readonly<Record<string, (args: unknown) => unknown>>; readonly views?: readonly View[]; readonly queries?: readonly Query[]; readonly runners?: readonly []; readonly runtimes?: readonly AnyRuntime[]; readonly surfaces?: readonly AnySurface[]; readonly sources?: readonly []; readonly evaluators?: readonly AnyEvaluator[]; readonly upcasters?: readonly AnyUpcaster[]; readonly observers?: readonly AnyObserver[]; readonly actions?: readonly RunnableAction[]; readonly seating?: Seating<readonly []>; readonly capabilities?: readonly string[]; readonly opens?: readonly string[]; readonly wraps?: readonly string[] }> = true;
```

Input object accepted by [`defineInstallation`](spec-core.md#defineinstallation), binding `name` and `spec` with optional `config`, `pack`, `test`, `admit`, `warn`, `fills`, `views`, deprecated `queries`, `runners`, [`runtimes`](runners.md#runtime-plugins), [`surfaces`](runners.md#surface-plugins), `sources`, `evaluators`, [`upcasters`](upcasters.md), `observers`, `actions`, `seating`, `capabilities`, `opens`, and `wraps`. See [Installation](../learn/01-why-telar.md#installation).

### `DefinedInstallation`

```ts
import type { AnyRunner, AnySource, ConfiguredInstallation, DeclareFrame, DefinedInstallation, InstallationCallReply, InstallationConfigBase } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<DefinedInstallation<"acme", InstallationConfigBase<readonly AnyRunner[], readonly AnySource[]>, InstallationConfigBase<readonly AnyRunner[], readonly AnySource[]>, readonly AnyRunner[], readonly AnySource[]>, { readonly name: "acme"; readonly runners: readonly AnyRunner[]; readonly sources: readonly AnySource[]; readonly declare: DeclareFrame<"acme">; readonly config: (settings: InstallationConfigBase<readonly AnyRunner[], readonly AnySource[]>) => ConfiguredInstallation<InstallationConfigBase<readonly AnyRunner[], readonly AnySource[]>, readonly AnyRunner[], readonly AnySource[]>; readonly call: (frame: unknown) => InstallationCallReply }> = true;
```

Frozen installation object returned by [`defineInstallation`](spec-core.md#defineinstallation), exposing `name`, `runners`, `sources`, `declare`, `config(settings)`, and `call(frame)`. See [Installation](../learn/01-why-telar.md#installation).

### `DisposableCache`

```ts
import type { DisposableCache } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<DisposableCache, { readonly grantee: string; readonly root: string; readonly path: string; readonly owner: "shared" | "ended-seat" }> = true;
```

One entry of `disposableCaches` in [`InstallationConfigBase`](#installationconfigbase): build output that `grantee` writes under its read-write files grant `root`, at the relative `path`, owned by every seat (`"shared"`) or by one seat whose id fills the single `{seat}` token (`"ended-seat"`). `telar check` and `telar host` validate each entry and then refuse every nonempty list as inactive, so declaring one changes nothing yet. See [Disposable caches](host.md#disposable-caches) and [Instance](../learn/05-versions-and-queries.md#instance).

### `InstallationCallReply`

```ts
import type { InstallationCallReply } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<InstallationCallReply, { readonly type: "answer"; readonly id: string; readonly value: unknown } | { readonly type: "error"; readonly id: string; readonly code: string; readonly message: string }> = true;
```

Tagged reply returned by `DefinedInstallation.call(frame)` from [`defineInstallation`](spec-core.md#defineinstallation): either `{ type: "answer", id, value }` or `{ type: "error", id, code, message }`. See [Installation](../learn/01-why-telar.md#installation).

### `InstallationConfigBase`

```ts
import type { AnyRunner, AnySource, DisposableCache, InstallationConfigBase, Seating, SourcesConfig } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<InstallationConfigBase<readonly AnyRunner[], readonly AnySource[]>, { readonly name: string; readonly seating?: Seating<readonly AnyRunner[]> | undefined; readonly surfaces?: Readonly<Record<string, Readonly<Record<string, unknown>>>> | undefined; readonly sources?: SourcesConfig<readonly AnySource[]> | undefined; readonly slots?: Readonly<Record<string, number | { readonly limit: number; readonly reserved: number }>> | undefined; readonly turnHoldsSql?: string | undefined; readonly diskBudgetBytes?: number | undefined; readonly sharedCaches?: Readonly<Record<string, { readonly maxBytes: number }>> | undefined; readonly disposableCaches?: readonly DisposableCache[] | undefined }> = true;
```

An installation can supply `turnHoldsSql` to defer new automatic work on individual cases. The host evaluates the read-only query as the installation against the current view, including `clock.now_ms`. Return one row per case with a nonempty `caseId` and a short `reason` (up to 512 bytes). A future integer `recheckAtMs` expires the cached result even when the trail is idle. Set `reason` to null with a deadline to schedule a future check without holding the case. An invalid query stops admission. Active turns finish, manual answers and observations remain available, and held debts and messages stay pending. `telar status` shows the reason for an automatic case once its active turn has finished.

Base shape for installation configuration settings accepted by [`defineInstallation`](spec-core.md#defineinstallation), carrying required `name` plus optional `seating`, `surfaces`, `sources`, named [slot](../learn/02-protocols-and-needs.md#slot) capacity `slots`, `diskBudgetBytes` ([Disk budget](host.md#disk-budget)), size-capped `sharedCaches` ([Seat workspace roots and shared caches](host.md#seat-workspace-roots-and-shared-caches)), and [`disposableCaches`](#disposablecache) ([Disk budget](host.md#disk-budget)). See [Instance](../learn/05-versions-and-queries.md#instance).

### `InstallationTest`

```ts
import type { TelarScenarioV1 } from "telar/scenario";
import type { InstallationTest, TrailProof } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<InstallationTest, { readonly scenario: TelarScenarioV1; readonly proofs?: readonly TrailProof[]; readonly failsWith?: undefined } | { readonly scenario: TelarScenarioV1; readonly failsWith: string; readonly proofs?: undefined }> = true;
```

One test entry yielded by `test` in [`defineInstallation`](spec-core.md#defineinstallation): either a passing `scenario` with optional [`TrailProof`](#trailproof) checks, or a mutant `scenario` with `failsWith` (and no `proofs`). See [Scenario](../learn/05-versions-and-queries.md#scenario).

### `SeatingFor`

```ts
import type { AnyRunner, DefinedInstallation, InstallationConfigBase, Seating, SeatingFor } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SeatingFor<DefinedInstallation<"a", InstallationConfigBase<readonly AnyRunner[]>, InstallationConfigBase<readonly AnyRunner[]>, readonly AnyRunner[]>>, Seating<readonly AnyRunner[]>> = true;
```

Utility type extracting the typed `Seating<Runners>` configuration shape from a [`DefinedInstallation`](#definedinstallation) or any object carrying `runners`. See [Runner](../learn/04-world-and-powers.md#runner).

### `SourcesFor`

```ts
import type { AnySource, DefinedInstallation, InstallationConfigBase, SourcesConfig, SourcesFor } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourcesFor<DefinedInstallation<"a", InstallationConfigBase<readonly [], readonly AnySource[]>, InstallationConfigBase<readonly [], readonly AnySource[]>, readonly [], readonly AnySource[]>>, SourcesConfig<readonly AnySource[]>> = true;
```

Utility type extracting the typed `SourcesConfig<Sources>` configuration shape from a [`DefinedInstallation`](#definedinstallation) or any object carrying `sources`. See [Source](../learn/04-world-and-powers.md#source).

### `TrailProof`

```ts
import type { Query, QueryArgInput, QueryArgs, TrailProof, View, ViewArgInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<TrailProof<number, QueryArgs>, { readonly view: View<number, QueryArgs>; readonly query?: undefined; readonly args?: ViewArgInput<QueryArgs>; readonly rows: readonly number[] } | { readonly query: Query<number, QueryArgs>; readonly view?: undefined; readonly args?: QueryArgInput<QueryArgs>; readonly rows: readonly number[] }> = true;
```

View (or deprecated query) assertion attached to a passing [`InstallationTest`](#installationtest) in [`defineInstallation`](spec-core.md#defineinstallation), naming a declared `view` (or deprecated `query`), optional `args`, and expected decoded `rows`. See [Query](../learn/05-versions-and-queries.md#query) and [Scenario](../learn/05-versions-and-queries.md#scenario).

### `Installation`

```ts
import type { AnyAction, AnyAuthClass, AnyCheck, AnyMessageKind, AnyProtocol, AnyRole, HooksDecl, Installation, JsonObject, RosterInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Installation, { readonly kind: "installation"; readonly name: string; readonly profile?: "m1"; readonly roles: readonly AnyRole[]; readonly classes: readonly AnyAuthClass[]; readonly root: AnyProtocol; readonly protocols: readonly AnyProtocol[]; readonly checks: readonly AnyCheck[]; readonly actions: readonly AnyAction[]; readonly messages: readonly AnyMessageKind[]; readonly roster: RosterInput; readonly hooks?: HooksDecl; readonly rules?: JsonObject }> = true;
```

Frozen uncompiled AST returned by [`installation`](spec-core.md#installation) and lowered to `TelarSpecV1` by [`compile`](spec-core.md#compile). See [Installation](../learn/01-why-telar.md#installation).

### `InstallationInput`

```ts
import type { AnyAction, AnyAuthClass, AnyCheck, AnyMessageKind, AnyProtocol, AnyRole, HooksDecl, InstallationInput, JsonObject, RosterInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<InstallationInput<AnyRole, AnyProtocol>, { readonly name: string; readonly profile?: "m1" | undefined; readonly roles: readonly AnyRole[]; readonly classes: readonly AnyAuthClass[]; readonly root: AnyProtocol; readonly protocols: readonly AnyProtocol[]; readonly checks?: readonly AnyCheck[] | undefined; readonly actions?: readonly AnyAction[] | undefined; readonly messages?: readonly AnyMessageKind[] | undefined; readonly roster: RosterInput; readonly hooks?: HooksDecl | undefined; readonly rules?: JsonObject | undefined }> = true;
```

Input object accepted by [`installation`](spec-core.md#installation), tying declared `roles` and `protocols` into the type-checked [`RosterInput`](#rosterinput) bindings. See [Installation](../learn/01-why-telar.md#installation).

### `RosterInput`

```ts
import type { GranteeGrantsDecl, RoleBindingDecl, RosterInput, SeatBindingDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RosterInput<"lead", "repo", "work">, { readonly seating: Readonly<Record<string, SeatBindingDecl>>; readonly bindings?: { readonly lead?: RoleBindingDecl<"repo", "work"> } | undefined; readonly caps: Readonly<Record<string, number>>; readonly spendCapUsd?: number | undefined; readonly grants?: Readonly<Record<string, GranteeGrantsDecl>> | undefined; readonly slots?: Readonly<Record<string, number | { readonly limit: number; readonly reserved: number }>> | undefined }> = true;
```

Roster section inside [`InstallationInput`](#installationinput) and [`Installation`](#installation), specifying `seating`, optional per-role `bindings`, concurrency `caps`, optional `spendCapUsd`, `grants`, and optional named [slot](../learn/02-protocols-and-needs.md#slot) `slots`. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

## Guides, roles, classes, checks, messages, and bounds

### `Guide`

```ts
import type { FieldRef, Guide } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Guide, { readonly kind: "guide"; readonly text: readonly string[]; readonly holes: readonly FieldRef[]; readonly template: string }> = true;
```

Frozen template object returned by [`guide`](spec-core.md#guide), holding literal `text` segments, interpolated [`FieldRef`](#fieldref) `holes`, and the lowered `{{field}}` `template` string. See [Message](../learn/03-roles-seats-and-views.md#message).

### `AckDef`

```ts
import type { AckDef, AnyContract, MissActionDef, NonEmpty } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AckDef, { readonly kind: "none" } | { readonly kind: "read"; readonly within: number; readonly onMiss: NonEmpty<MissActionDef> } | { readonly kind: "answer"; readonly shape: "ack" | AnyContract; readonly within: number; readonly onMiss: NonEmpty<MissActionDef> }> = true;
```

Acknowledgment policy AST produced by [`ack`](spec-core.md#ack) (`ack.none()`, `ack.read(...)`, `ack.answer(...)`) and attached to a [`MessageKind`](#messagekind) or [`ProtocolAckOverride`](#protocolackoverride). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `AnyAuthClass`

```ts
import type { AnyAuthClass, AuthClass } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyAuthClass, AuthClass> = true;
```

Erased alias for [`AuthClass`](#authclass) with an arbitrary class name, used in heterogeneous class arrays and [`authorize`](spec-core.md#authorize) inputs. See [Class](../learn/02-protocols-and-needs.md#class).

### `AnyCheck`

```ts
import type { AnyCheck, Check } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyCheck, Check> = true;
```

Erased alias for [`Check`](#check) with arbitrary id and input contract, used in installation `checks` lists and class `requires` arrays. See [Check](../learn/02-protocols-and-needs.md#check).

### `AnyMessageKind`

```ts
import type { AnyMessageKind, MessageKind } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyMessageKind, MessageKind> = true;
```

Erased alias for [`MessageKind`](#messagekind) with arbitrary name and payload contract, used in installation `messages`, [`received`](spec-core.md#received), and [`ProtocolAckOverride`](#protocolackoverride). See [Message](../learn/03-roles-seats-and-views.md#message).

### `AnyNamedBound`

```ts
import type { AnyNamedBound, NamedBound } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyNamedBound, NamedBound> = true;
```

Erased alias for [`NamedBound`](#namedbound) with an arbitrary bound name, accepted as part of [`StepBoundInput`](#stepboundinput). See [Bound](../learn/02-protocols-and-needs.md#bound).

### `AnyRole`

```ts
import type { AnyRole, Role } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyRole, Role> = true;
```

Erased alias for [`Role`](#role) with arbitrary name and label map, used wherever a builder accepts any declared role. See [Role](../learn/02-protocols-and-needs.md#role).

### `ArgsForContract`

```ts
import type { ArgsForContract, ArgInput, OptionalType, StructContract, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<ArgsForContract<StructContract<"c", { a: TypeDef<string>; b: OptionalType<TypeDef<number>> }>>>, { readonly a: ArgInput<string>; readonly b?: ArgInput<number> }> = true;
```

Mapped type turning a [`StructContract`](#structcontract) into the step argument object expected when calling a [`Check`](#check), action, or [`emit`](spec-core.md#emit), preserving required versus optional keys. See [Contract](../learn/02-protocols-and-needs.md#contract).

### `AuthClass`

```ts
import type { AnyCheck, AnyRole, AuthClass, DelegationInput, EvidenceDelegationInput, NonEmpty } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AuthClass<"ops">, { readonly kind: "class"; readonly name: "ops"; readonly authorized: NonEmpty<AnyRole>; readonly delegatedWhenAway?: readonly DelegationInput[]; readonly delegatedWithEvidence?: readonly EvidenceDelegationInput[]; readonly requires: readonly AnyCheck[]; readonly admitsImpossible: boolean; readonly guide?: string }> = true;
```

Frozen authorization class AST returned by [`defineClass`](spec-core.md#defineclass), naming `authorized` roles, optional `delegatedWhenAway` and `delegatedWithEvidence` delegations, required `requires` checks, `admitsImpossible`, and optional `guide`. See [Class](../learn/02-protocols-and-needs.md#class) and [Authorization](../learn/02-protocols-and-needs.md#authorization).

### `BoundByFieldInput`

```ts
import type { BoundByFieldInput, FieldRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<BoundByFieldInput, { readonly field: string | FieldRef; readonly values: Readonly<Record<string, number>> }> = true;
```

Per-field bound override inside [`BoundSpecInput`](#boundspecinput) for [`bound`](spec-core.md#bound), mapping values of case `field` to positive integer limits. See [Bound](../learn/02-protocols-and-needs.md#bound).

### `BoundSpecInput`

```ts
import type { AnyRole, BoundByFieldInput, BoundSpecInput, Guide } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<BoundSpecInput, { readonly max: number; readonly byField?: BoundByFieldInput | undefined; readonly onLimit: AnyRole; readonly guide?: Guide | undefined }> = true;
```

Definition object passed to [`bound`](spec-core.md#bound), setting the default positive `max` count, optional [`BoundByFieldInput`](#boundbyfieldinput) `byField` map, `onLimit` role, and optional [`Guide`](#guide). See [Bound](../learn/02-protocols-and-needs.md#bound).

### `Check`

```ts
import type { ArgsForContract, Check, CheckNeedNode, CheckObserveDecl, FieldHandlesOf, Guide, StructContract, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type In = StructContract<"c", { readonly a: TypeDef<string> }>; export const check: Eq<Check<"chk", In>, { readonly kind: "check"; readonly id: "chk"; readonly input: In; readonly evaluator?: string; readonly observe?: CheckObserveDecl; readonly advisory?: boolean; readonly guide?: string; (args: ArgsForContract<In>, opts?: { readonly guide?: Guide | ((input: FieldHandlesOf<{ readonly a: TypeDef<string> }>) => Guide) | undefined }): CheckNeedNode }> = true;
```

Frozen callable check handle returned by [`check`](spec-core.md#check); invoking it with typed [`ArgsForContract`](#argsforcontract) arguments produces a [`CheckNeedNode`](#checkneednode). See [Check](../learn/02-protocols-and-needs.md#check).

### `CheckNeedNode`

```ts
import type { AnyCheck, CheckNeedNode } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CheckNeedNode, { readonly kind: "check-need"; readonly check: AnyCheck; readonly args: Readonly<Record<string, unknown>>; readonly expect?: boolean; readonly guide?: string }> = true;
```

Check-need AST returned by calling a [`Check`](#check) handle or negated with [`checkFailed`](spec-core.md#checkfailed) (`expect: false`). See [Check](../learn/02-protocols-and-needs.md#check).

### `DelegationInput`

```ts
import type { AnyRole, DelegationInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<DelegationInput, { readonly role: AnyRole; readonly for: AnyRole }> = true;
```

Away-delegation entry inside [`defineClass`](spec-core.md#defineclass) (`delegatedWhenAway`), allowing `role` to act on behalf of `for` when `for` is away. See [Class](../learn/02-protocols-and-needs.md#class) and [Authorization](../learn/02-protocols-and-needs.md#authorization).

### `EvidenceDelegationInput`

```ts
import type { AnyRole, EvidenceDelegationInput, NonEmpty } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<EvidenceDelegationInput, { readonly role: AnyRole; readonly for: AnyRole; readonly field: string; readonly kinds: NonEmpty<string> }> = true;
```

Evidence-gated delegation entry inside [`defineClass`](spec-core.md#defineclass) (`delegatedWithEvidence`), allowing `role` to act on behalf of `for` (`for` must be listed in `authorized`, `role !== for`, and at most one entry per `role`) when the answer payload carries a matching reference at `field`.

`field` traverses the answer payload with `.` or `/` segment separators (trimmed, non-blank segments) and `*` wildcards over arrays; at the leaf it reads either a single reference object or an array of objects, keeping items whose `kind` is in `kinds` and that carry a non-blank `id` or `url`. Authority resolves in precedence order: direct `authorized` membership first, then an applicable `delegatedWhenAway` entry while `for` is away, and `delegatedWithEvidence` only when neither earlier rule applies. This gate validates the presence and shape of a citation in the answer payload and records it on `authorization-recorded`; it does not verify the external message or its author ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md)).

```ts
import { defineClass, role } from "telar/spec";

const owner = role("owner", { view: "all" });
const proxy = role("proxy", { view: "all" });

export const money = defineClass("money", {
  authorized: [owner],
  delegatedWithEvidence: [
    { role: proxy, for: owner, field: "decisions/*/evidence", kinds: ["user-message"] },
  ],
});
```

See [Class](../learn/02-protocols-and-needs.md#class) and [Authorization](../learn/02-protocols-and-needs.md#authorization).

### `InlineBound`

```ts
import type { BoundSpecInput, InlineBound } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<InlineBound, { readonly kind: "inline-bound"; readonly spec: BoundSpecInput }> = true;
```

Single-step bound AST returned by `bound(def)` in [`bound`](spec-core.md#bound) and passed to [`step`](spec-core.md#step) via [`StepBoundInput`](#stepboundinput). See [Bound](../learn/02-protocols-and-needs.md#bound).

### `MessageArgRef`

```ts
import type { MessageArgRef, MessageFieldName } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<MessageArgRef, { readonly kind: "message-arg"; readonly field: MessageFieldName }> = true;
```

Reference to a field of a missed message (`"id" | "kind" | "toRole" | "case"`), exposed as `msg.id`, `msg.kind`, `msg.toRole`, and `msg.case` on [`msg`](spec-core.md#msg). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `MessageKind`

```ts
import type { AckDef, Guide, MessageKind, StructContract, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type P = StructContract<"p", { readonly a: TypeDef<string> }>; export const check: Eq<MessageKind<"ping", P>, { readonly kind: "message-kind"; readonly name: "ping"; readonly payload: P; readonly template: Guide; readonly ack: AckDef }> = true;
```

Frozen message declaration AST returned by [`message`](spec-core.md#message), binding `name`, struct `payload` contract, [`Guide`](#guide) `template`, and [`AckDef`](#ackdef) policy. See [Message](../learn/03-roles-seats-and-views.md#message).

### `MissActionDef`

```ts
import type { AnyRole, MissActionDef, MissArgInput, ProtocolTarget } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<MissActionDef, { readonly kind: "redeliver" } | { readonly kind: "open-on-miss"; readonly protocol: ProtocolTarget; readonly forRole: AnyRole; readonly data: Readonly<Record<string, MissArgInput>> }> = true;
```

Action run when an acknowledgment deadline is missed, constructed by [`redeliver`](spec-core.md#redeliver) or [`openOnMiss`](spec-core.md#openonmiss) for [`ack`](spec-core.md#ack) `onMiss` lists. See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `MissArgInput`

```ts
import type { JsonValue, LiteralRef, MessageArgRef, MissArgInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<MissArgInput, MessageArgRef | LiteralRef | JsonValue> = true;
```

Allowed value in the `data` map of [`openOnMiss`](spec-core.md#openonmiss): a [`MessageArgRef`](#messageargref) from [`msg`](spec-core.md#msg), a [`LiteralRef`](#literalref), or a plain JSON value. See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `NamedBound`

```ts
import type { BoundSpecInput, NamedBound } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NamedBound<"reopen">, { readonly kind: "named-bound"; readonly name: "reopen"; readonly spec: BoundSpecInput }> = true;
```

Shared bound AST returned by `bound(name, def)` in [`bound`](spec-core.md#bound) so multiple steps in one protocol share one counter. See [Bound](../learn/02-protocols-and-needs.md#bound).

### `ProtocolTarget`

```ts
import type { ProtocolTarget } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ProtocolTarget, { readonly kind: "protocol" | "protocol-ref"; readonly name: string }> = true;
```

Minimal target shape (`{ kind: "protocol" | "protocol-ref", name }`) satisfied by both [`Protocol`](#protocol) and [`ProtocolRef`](#protocolref) in [`openChild`](spec-core.md#openchild), [`childrenEnded`](spec-core.md#childrenended), and [`openOnMiss`](spec-core.md#openonmiss). See [Protocol](../learn/01-why-telar.md#protocol).

### `SectionArgInput`

```ts
import type { FieldRef, SectionArgInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SectionArgInput, "$case" | "$parent" | FieldRef | { readonly $field: string }> = true;
```

Argument binding value in [`DisplaySectionInput`](#displaysectioninput)`.args`, resolving `"$case"`, `"$parent"`, or a case data field (`FieldRef` or `{ $field }`). See [Protocol](../learn/01-why-telar.md#protocol) and [View](../learn/03-roles-seats-and-views.md#view).

### `DisplaySectionInput`

```ts
import type { DisplaySectionInput, SectionArgInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<DisplaySectionInput, { readonly view: string; readonly args?: Readonly<Record<string, SectionArgInput>> | undefined; readonly show?: readonly string[] | undefined; readonly limit?: number | undefined }> = true;
```

Embedded view section declaration in [`ProtocolDisplay`](#protocoldisplay)`.sections` or [`RoleProtocolBriefInput`](#roleprotocolbriefinput)`.sections`, naming a declared `view`, optional argument bindings, optional `show` override (1 to 4 non-json columns), and optional positive `limit`. See [View](../learn/03-roles-seats-and-views.md#view), [`telar case`](cli.md#telar-case), and [`telar show`](cli.md#telar-show).

### `RoleProtocolBriefInput`

```ts
import type { DisplaySectionInput, FieldRef, RoleProtocolBriefDecl, RoleProtocolBriefInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RoleProtocolBriefInput, { readonly childReply?: RoleProtocolBriefDecl["childReply"]; readonly fields?: readonly (string | FieldRef)[] | undefined; readonly sections?: readonly DisplaySectionInput[] | undefined }> = true;
```

Per-protocol brief entry in [`RoleBriefMap`](#rolebriefmap), selecting ordered `fields` and embedded `sections` for a role's debts on that protocol in [`telar show`](cli.md#telar-show). See [Role](../learn/02-protocols-and-needs.md#role) and [View](../learn/03-roles-seats-and-views.md#view).

Use `childReply` when a seat bound to one case needs an answer from a child it cannot open. On the step that opens the child, save `cause.fact` in the parent's `parentField` and the child's `childField`. Save `seat.id` in the child's `recipientField`. Derive both identifiers from the step, never from text supplied by an agent. Clear the parent's key on withdrawal and replace it on each new request.

The role brief names the child `protocol`, its final `state` and one result `field`. When the seat owes a state answer, `telar show --full --json` includes the value as `childReply` in the debt's fields. This reserves the name `childReply` in that brief. Exactly one direct child at the same spec version must match the request and seat. An empty key, an ambiguous match, a different final state or an unfinished child produces no reply. The seat's view of cases and messages stays unchanged. Include only content intended for the recipient in the result field.

### `RoleBriefMap`

```ts
import type { RoleBriefMap, RoleProtocolBriefInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RoleBriefMap, Readonly<Record<string, RoleProtocolBriefInput>>> = true;
```

Map from protocol name to [`RoleProtocolBriefInput`](#roleprotocolbriefinput) accepted by [`role`](spec-core.md#role)`.brief` in place of a legacy `BriefPiece[]` array. See [Role](../learn/02-protocols-and-needs.md#role).

### `Role`

```ts
import type { BriefPiece, NonEmpty, Role, RoleBriefMap, ViewKind } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type L = { readonly tier: NonEmpty<"a"> }; export const check: Eq<Role<"lead", L>, { readonly kind: "role"; readonly name: "lead"; readonly view: ViewKind; readonly includePredecessor?: boolean; readonly seatLabels?: L; readonly guide?: string; readonly brief?: readonly BriefPiece[] | RoleBriefMap }> = true;
```

Frozen role AST returned by [`role`](spec-core.md#role), carrying `name`, default `view`, optional `includePredecessor`, `seatLabels`, `guide`, and `brief` (`BriefPiece[]` or [`RoleBriefMap`](#rolebriefmap)). See [Role](../learn/02-protocols-and-needs.md#role) and [View](../learn/03-roles-seats-and-views.md#view).

### `RoleBriefOverride`

```ts
import type { AnyRole, BriefPiece, RoleBriefOverride } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RoleBriefOverride, { readonly kind: "role-brief"; readonly role: AnyRole; readonly pieces: readonly BriefPiece[] }> = true;
```

Per-protocol brief override AST returned by [`roleBrief`](spec-core.md#rolebrief) for `protocol(..., { roleBriefs })`. See [Role](../learn/02-protocols-and-needs.md#role) and [View](../learn/03-roles-seats-and-views.md#view).

### `RoleViewOverride`

```ts
import type { AnyRole, RoleViewOverride, ViewKind } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RoleViewOverride, { readonly kind: "role-view"; readonly role: AnyRole; readonly view: ViewKind; readonly includePredecessor?: boolean }> = true;
```

Per-protocol view override AST returned by [`roleView`](spec-core.md#roleview) for `protocol(..., { roleViews })`. See [View](../learn/03-roles-seats-and-views.md#view).

### `SeatLabelsDef`

```ts
import type { NonEmpty, SeatLabelsDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SeatLabelsDef, Readonly<Record<string, NonEmpty<string>>>> = true;
```

Map from label key to non-empty allowed label values passed as `seatLabels` to [`role`](spec-core.md#role) and constrained by [`SeatLabelReq`](#seatlabelreq). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `StepBoundInput`

```ts
import type { AnyNamedBound, InlineBound, StepBoundInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<StepBoundInput, InlineBound | AnyNamedBound> = true;
```

Union of [`InlineBound`](#inlinebound) and [`AnyNamedBound`](#anynamedbound) accepted by the `bound` option of [`step`](spec-core.md#step). See [Bound](../learn/02-protocols-and-needs.md#bound).

## Protocols and steps

### `AnswerNeedOpts`

```ts
import type { AnswerNeedOpts, Guide, NonEmpty, SeatLabelReq } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnswerNeedOpts<"Go" | "Stop", { readonly kind: readonly ["human"] }>, { readonly variants?: NonEmpty<"Go" | "Stop"> | undefined; readonly seatLabel?: SeatLabelReq<{ readonly kind: readonly ["human"] }> | undefined; readonly guide?: Guide | undefined }> = true;
```

Options object accepted as the third argument to [`answer`](spec-core.md#answer), allowing variant filtering, [`SeatLabelReq`](#seatlabelreq) label constraints, and an optional [`Guide`](#guide). See [Answer](../learn/02-protocols-and-needs.md#answer).

### `AnyProtocol`

```ts
import type { AnyProtocol, Protocol } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyProtocol, Protocol> = true;
```

Erased alias for [`Protocol`](#protocol) with arbitrary name, state set, and data shape, used in [`InstallationInput`](#installationinput) and [`Installation`](#installation). See [Protocol](../learn/01-why-telar.md#protocol).

### `AnyProtocolRef`

```ts
import type { AnyProtocolRef, ProtocolRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyProtocolRef, ProtocolRef> = true;
```

Erased alias for [`ProtocolRef`](#protocolref) with arbitrary name and state sets. See [Protocol](../learn/01-why-telar.md#protocol).

### `AnyStep`

```ts
import type { AnyStep, Step } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyStep, Step> = true;
```

Erased alias for [`Step`](#step) with arbitrary name and endpoint states, stored in [`Protocol`](#protocol)`.steps`. See [Step](../learn/01-why-telar.md#step).

### `ChildFilterInput`

```ts
import type { ChildFilterInput, FieldRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ChildFilterInput, { readonly childField: string | FieldRef; readonly parentField: string | FieldRef }> = true;
```

Equality filter (`where`) for [`childrenEnded`](spec-core.md#childrenended), [`childrenIn`](spec-core.md#childrenin), [`childrenEndedIn`](spec-core.md#childrenendedin), and [`anyChildEndedIn`](spec-core.md#anychildendedin), matching `childField` on each child case to `parentField` on the parent case. See [Need](../learn/02-protocols-and-needs.md#need).

### `Effect`

```ts
import type { AnyMessageKind, AnyRole, ArgInput, CallActionEffectNode, Effect, ProtocolTarget, RecordMode } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Effect, CallActionEffectNode | { readonly kind: "record-data-effect"; readonly mode: RecordMode; readonly targetField: string; readonly source: unknown } | { readonly kind: "open-child-effect"; readonly protocol: ProtocolTarget; readonly under?: ProtocolTarget; readonly forRole: AnyRole; readonly seatScopeFrom?: string; readonly data: Readonly<Record<string, unknown>> } | { readonly kind: "emit-message-effect"; readonly message: AnyMessageKind; readonly toRole: AnyRole; readonly payload?: Readonly<Record<string, unknown>> } | { readonly kind: "cancel-children-effect"; readonly reason: ArgInput<string> }> = true;
```

Discriminated union of step effects (`"call-action-effect" | "record-data-effect" | "open-child-effect" | "emit-message-effect" | "cancel-children-effect"`) produced by actions, [`set`](spec-core.md#set), [`append`](spec-core.md#append), [`openChild`](spec-core.md#openchild), [`emit`](spec-core.md#emit), and [`cancelChildren`](spec-core.md#cancelchildren). See [Effect](../learn/02-protocols-and-needs.md#effect).

### `FieldHandlesOfProtocolData`

```ts
import type { FieldHandlesOfProtocolData, FieldRef, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<FieldHandlesOfProtocolData<{ readonly title: TypeDef<string> }>, { readonly title: FieldRef<"title", string> }> = true;
```

Conditional type resolving typed [`FieldRef`](#fieldref) handles passed to the `guide` callback of [`protocol`](spec-core.md#protocol) from a [`FieldTable`](#fieldtable), [`StructContract`](#structcontract), or [`FieldSchemaMap`](#fieldschemamap). See [Protocol](../learn/01-why-telar.md#protocol).

### `Need`

```ts
import type { AnyAuthClass, AnyContract, AnyMessageKind, AnyRole, CheckNeedNode, ChildFilterInput, Need, NonEmpty, ProtocolTarget } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Need, CheckNeedNode | { readonly kind: "answer-need"; readonly roles: NonEmpty<AnyRole>; readonly shape: AnyContract; readonly variants?: NonEmpty<string>; readonly seatLabel?: { readonly key: string; readonly values: NonEmpty<string> }; readonly guide?: string } | { readonly kind: "auth-need"; readonly cls: AnyAuthClass; readonly guide?: string } | { readonly kind: "auth-from-field-need"; readonly field: string; readonly allowed: NonEmpty<AnyAuthClass>; readonly guide?: string } | { readonly kind: "children-need"; readonly protocol?: ProtocolTarget; readonly condition: "ended" | "state" | "ended-in" | "any-ended-in"; readonly state?: string; readonly states?: readonly string[]; readonly where?: ChildFilterInput; readonly allowEmpty: boolean; readonly replacements?: string; readonly guide?: string } | { readonly kind: "message-need"; readonly message: AnyMessageKind; readonly from: NonEmpty<AnyRole>; readonly guide?: string } | { readonly kind: "bound-reached-need"; readonly step: string; readonly guide?: string } | { readonly kind: "cases-ended-need"; readonly field: string; readonly guide?: string } | { readonly kind: "parent-need"; readonly parentField: string; readonly op: "eq" | "ne"; readonly childField: string; readonly guide?: string } | { readonly kind: "slot-need"; readonly slot: string; readonly guide?: string } | { readonly kind: "any-need"; readonly of: readonly [Need, Need, ...Need[]]; readonly guide?: string }> = true;
```

Discriminated union of all step-need ASTs (`"check-need"`, `"answer-need"`, `"auth-need"`, `"auth-from-field-need"`, `"children-need"`, `"message-need"`, `"bound-reached-need"`, `"cases-ended-need"`, `"parent-need"`, `"slot-need"`, `"any-need"`), constructed by the need helpers in [Spec core](spec-core.md#protocols-steps-needs-and-effects). See [Need](../learn/02-protocols-and-needs.md#need).

### `ProtocolDisplay`

```ts
import type { DisplaySectionInput, ProtocolDisplay } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ProtocolDisplay, { readonly title?: string; readonly prompt?: string; readonly link?: string; readonly fields?: readonly string[]; readonly sections?: readonly DisplaySectionInput[] }> = true;
```

Protocol-level display AST stored on [`Protocol`](#protocol)`.display`, declaring optional `title`, `prompt`, and `link` templates, ordered `fields`, and embedded `sections`. See [Protocol](../learn/01-why-telar.md#protocol), [`telar status`](cli.md#telar-status), [`telar case`](cli.md#telar-case), and [`telar cases`](cli.md#telar-cases).

### `Protocol`

```ts
import type { AnyStep, BriefPiece, NonEmpty, Protocol, ProtocolAckOverride, ProtocolDisplay, ProtocolTarget, ProtocolWithdraw, RoleBriefOverride, RoleViewOverride, TypeDef, UpcasterId } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type D = { readonly title: TypeDef<string> }; export const check: Eq<Protocol<"work", "open" | "done", "done", D>, { readonly kind: "protocol"; readonly name: "work"; readonly states: readonly ["open" | "done", "open" | "done", ...("open" | "done")[]]; readonly start: "open" | "done"; readonly final: NonEmpty<"done">; readonly standing?: readonly ("open" | "done")[]; readonly orderBy?: string; readonly slots?: Readonly<Record<string, NonEmpty<"open" | "done">>>; readonly data: D; readonly dataName?: string; readonly openDataName?: string; readonly predecessor?: { readonly field: string; readonly protocol?: ProtocolTarget }; readonly roleViews: readonly RoleViewOverride[]; readonly brief?: readonly BriefPiece[]; readonly roleBriefs: readonly RoleBriefOverride[]; readonly display?: ProtocolDisplay; readonly guide?: string; readonly children: readonly ProtocolTarget[]; readonly acks: readonly ProtocolAckOverride[]; readonly upcaster?: UpcasterId; readonly withdraw?: ProtocolWithdraw<"open" | "done">; readonly steps: NonEmpty<AnyStep> }> = true;
```

Frozen protocol AST returned by [`protocol`](spec-core.md#protocol), recording states, start/final/standing sets, optional named `slots`, case `data`, predecessor linkage, view/brief/ack overrides, optional [`ProtocolDisplay`](#protocoldisplay), child targets, the optional [`upcaster`](upcasters.md) id, optional [`ProtocolWithdraw`](#protocolwithdraw), and `steps`. See [Protocol](../learn/01-why-telar.md#protocol).

### `ProtocolWithdraw`

```ts
import type { AnyRole, Effect, NonEmpty, ProtocolWithdraw } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ProtocolWithdraw<"open" | "done">, { readonly roles: NonEmpty<AnyRole>; readonly states?: NonEmpty<"open" | "done">; readonly then: readonly Effect[]; readonly guide?: string }> = true;
```

Protocol-level withdraw AST stored on [`Protocol`](#protocol)`.withdraw`, declaring authorized `roles`, optional allowed non-final `states`, cleanup `then` effects, and optional refusal `guide`. See [Withdraw](../learn/02-protocols-and-needs.md#withdraw) and [`telar withdraw`](cli.md#telar-withdraw).

### `ProtocolAckOverride`

```ts
import type { AckDef, AnyMessageKind, ProtocolAckOverride } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ProtocolAckOverride, { readonly message: AnyMessageKind; readonly ack: AckDef }> = true;
```

Per-protocol override of a [`MessageKind`](#messagekind)'s [`AckDef`](#ackdef) policy, passed in the `acks` array of [`protocol`](spec-core.md#protocol). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `ProtocolDataInput`

```ts
import type { AnyContract, FieldSchemaMap, FieldTable, ProtocolDataInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ProtocolDataInput, FieldTable | AnyContract | FieldSchemaMap> = true;
```

Accepted shapes for the `data` property of [`protocol`](spec-core.md#protocol): a [`FieldTable`](#fieldtable) from [`fields`](spec-schema.md#fields), a named [`Contract`](#contract), or an inline [`FieldSchemaMap`](#fieldschemamap). See [Protocol](../learn/01-why-telar.md#protocol) and [Schema](../learn/02-protocols-and-needs.md#schema).

### `ProtocolRef`

```ts
import type { ProtocolRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ProtocolRef<"work", "open" | "done", "done">, { readonly kind: "protocol-ref"; readonly name: "work"; readonly states?: readonly ("open" | "done")[]; readonly final?: readonly "done"[]; readonly standing?: readonly ("open" | "done")[] }> = true;
```

Frozen forward reference AST returned by [`protocolRef`](spec-core.md#protocolref), carrying `name` and optional `states`, `final`, and `standing` sets for mutually recursive protocols. See [Protocol](../learn/01-why-telar.md#protocol).

### `SeatLabelReq`

```ts
import type { NonEmpty, SeatLabelReq } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SeatLabelReq<{ readonly tier: readonly ["a", "b"] }>, { readonly key: "tier"; readonly values: NonEmpty<"a" | "b"> }> = true;
```

Type-checked `{ key, values }` label requirement derived from a role's [`SeatLabelsDef`](#seatlabelsdef), used inside [`AnswerNeedOpts`](#answerneedopts) for [`answer`](spec-core.md#answer). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `Step`

```ts
import type { Effect, Need, Step, StepBoundInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Step<"go", "open", "done">, { readonly kind: "step"; readonly name: "go"; readonly from: "open"; readonly to: "done"; readonly needs: readonly Need[]; readonly then: readonly Effect[]; readonly bound?: StepBoundInput; readonly order?: string; readonly optional?: true; readonly guide?: string }> = true;
```

Frozen transition AST returned by [`step`](spec-core.md#step), connecting `from` to `to` with `needs`, `then` effects, optional [`StepBoundInput`](#stepboundinput), `optional: true`, and `guide`. See [Step](../learn/01-why-telar.md#step).

## Schemas and contracts

### `AnnotationsInput`

```ts
import type { AnnotationsInput, Audience, Guide, JsonValue } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnnotationsInput, { readonly description?: string | undefined; readonly examples?: readonly JsonValue[] | undefined; readonly audience?: Audience | undefined; readonly guide?: Guide | undefined }> = true;
```

Shared metadata options accepted by every [`t`](spec-schema.md#t) schema builder except `t.optional`: optional `description`, `examples`, `audience`, and [`Guide`](#guide). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `AnyContract`

```ts
import type { AnyContract, AnyTypeDef, Contract } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyContract, Contract<string, AnyTypeDef, unknown, unknown>> = true;
```

Erased contract AST satisfied by any [`Contract`](#contract) or [`StructContract`](#structcontract), used where a builder accepts any named contract. See [Contract](../learn/02-protocols-and-needs.md#contract).

### `AnyFieldSchemaEntry`

```ts
import type { AnyFieldSchemaEntry, AnyTypeDef, OptionalType } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyFieldSchemaEntry, AnyTypeDef | OptionalType> = true;
```

One field value inside a [`FieldSchemaMap`](#fieldschemamap): either a required [`AnyTypeDef`](#anytypedef) or an [`OptionalType`](#optionaltype) from `t.optional(...)`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `AnyStructContract`

```ts
import type { AnyStructContract, StructContract } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyStructContract, StructContract> = true;
```

Erased alias for [`StructContract`](#structcontract), required where a contract must be a struct (such as check inputs, action inputs, and message payloads). See [Contract](../learn/02-protocols-and-needs.md#contract).

### `AnyStructType`

```ts
import type { AnyStructType, FieldSchemaMap, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<AnyStructType>, Flat<TypeDef & { readonly shapeKind: "struct"; readonly fields: FieldSchemaMap }>> = true;
```

Erased struct schema AST satisfied by any [`StructType`](#structtype) returned by `t.struct(...)` on [`t`](spec-schema.md#t). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `AnyTaggedStruct`

```ts
import type { AnyTaggedStruct, FieldSchemaMap, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<AnyTaggedStruct>, Flat<TypeDef & { readonly shapeKind: "tagged"; readonly tagKey: string; readonly tagValue: string; readonly fields: FieldSchemaMap }>> = true;
```

Erased tagged-struct schema AST satisfied by any [`TaggedStructType`](#taggedstructtype) returned by `t.tagged(...)` on [`t`](spec-schema.md#t). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `AnyTypeDef`

```ts
import type { AnyContract, AnyTypeDef, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyTypeDef, TypeDef | AnyContract> = true;
```

Erased schema AST accepted anywhere a type definition is required (either a [`TypeDef`](#typedef) from [`t`](spec-schema.md#t) or an [`AnyContract`](#anycontract) from [`contract`](spec-schema.md#contract)). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `AnyUnionType`

```ts
import type { AnyStructType, AnyUnionType, Infer, VariantsOf } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: [Eq<keyof AnyUnionType & string, "kind" | "node" | "shapeKind" | "tagKey" | "variants">, Eq<Pick<AnyUnionType, "kind" | "shapeKind" | "tagKey" | "variants">, { readonly kind: "type"; readonly shapeKind: "union"; readonly tagKey: string; readonly variants: Readonly<Record<string, AnyStructType>> }>, Eq<Infer<AnyUnionType>, unknown>, Eq<VariantsOf<AnyUnionType>, string>] = [true, true, true, true];
```

Erased union schema AST satisfied by [`UnionType`](#uniontype) and [`FlattenedUnionType`](#flatteneduniontype) from `t.union(...)` and `t.unionOf(...)` on [`t`](spec-schema.md#t). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `ArrayOpts`

```ts
import type { AnnotationsInput, ArrayOpts } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<ArrayOpts<true>>, Flat<AnnotationsInput & { readonly nonEmpty?: true | undefined }>> = true;
```

Options accepted by `t.array(item, opts?)` on [`t`](spec-schema.md#t), extending [`AnnotationsInput`](#annotationsinput) with optional `nonEmpty`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `BooleanOpts`

```ts
import type { AnnotationsInput, BooleanOpts } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<BooleanOpts<"Flag">>, Flat<AnnotationsInput & { readonly brand?: "Flag" | undefined }>> = true;
```

Options accepted by `t.boolean(opts?)` on [`t`](spec-schema.md#t), extending [`AnnotationsInput`](#annotationsinput) with an optional nominal `brand`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `Brand`

```ts
import type { Brand } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: [Eq<Brand<string, "Sha"> extends string ? true : false, true>, Eq<string extends Brand<string, "Sha"> ? true : false, false>, Eq<Brand<string, "Sha"> extends Brand<string, "Other"> ? true : false, false>] = [true, true, true];
```

Nominal branding helper intersecting primitive `T` with a unique symbol tag for brand name `B`, returned inside `TypeDef` by branded [`t`](spec-schema.md#t) builders. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `CaseRef`

```ts
import type { Brand, CaseRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CaseRef, Brand<string, "CaseRef">> = true;
```

Branded string type (`Brand<string, "CaseRef">`) carried by the [`caseRef`](spec-schema.md#caseref) schema for references to another case id. See [Ref](../learn/02-protocols-and-needs.md#ref).

### `Contract`

```ts
import type { Contract, Infer, TypeDef, VariantsOf } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type C = Contract<"c", TypeDef<string>, string, "A">; export const check: [Eq<keyof C & string, "kind" | "name" | "schema">, Eq<Pick<C, "kind" | "name" | "schema">, { readonly kind: "contract"; readonly name: "c"; readonly schema: TypeDef<string> }>, Eq<Infer<C>, string>, Eq<VariantsOf<C>, "A">] = [true, true, true, true];
```

Frozen named contract AST returned by `contract(name, schema)` in [`contract`](spec-schema.md#contract), preserving `name`, `schema`, inferred value type `T`, and union variant names `V`. See [Contract](../learn/02-protocols-and-needs.md#contract).

### `FieldHandlesOf`

```ts
import type { FieldHandlesOf, FieldRef, OptionalType, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<FieldHandlesOf<{ a: TypeDef<string>; b: OptionalType<TypeDef<number>> }>, { readonly a: FieldRef<"a", string>; readonly b: FieldRef<"b", number | undefined> }> = true;
```

Mapped type producing typed [`FieldRef`](#fieldref) handles for every key of a [`FieldSchemaMap`](#fieldschemamap), exposed on [`StructContract`](#structcontract)`.fields` and struct `guide` callbacks. See [Contract](../learn/02-protocols-and-needs.md#contract).

### `FieldSchemaMap`

```ts
import type { AnyFieldSchemaEntry, FieldSchemaMap } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<FieldSchemaMap, Readonly<Record<string, AnyFieldSchemaEntry>>> = true;
```

Readonly record mapping field names to [`AnyFieldSchemaEntry`](#anyfieldschemaentry) schemas, accepted by `t.struct`, `t.tagged`, `t.union`, and [`contract`](spec-schema.md#contract). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `FlattenedUnionType`

```ts
import type { AnyStructType, FlattenedUnionType, Infer, VariantsOf } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type U = FlattenedUnionType<"A" | "B", { readonly _tag: "A" } | { readonly _tag: "B" }>; export const check: [Eq<keyof U & string, "kind" | "node" | "shapeKind" | "tagKey" | "variants">, Eq<Pick<U, "kind" | "shapeKind" | "tagKey" | "variants">, { readonly kind: "type"; readonly shapeKind: "union"; readonly tagKey: string; readonly variants: Readonly<Record<string, AnyStructType>> }>, Eq<Infer<U>, { readonly _tag: "A" } | { readonly _tag: "B" }>, Eq<VariantsOf<U>, "A" | "B">] = [true, true, true, true];
```

Union schema AST returned by `t.unionOf(members, opts?)` on [`t`](spec-schema.md#t), flattening member variants into one discriminated union while tracking variant tags `Variants` and inferred union `Value`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `Infer`

```ts
import type { Infer, OptionalType, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<[Infer<TypeDef<number>>, Infer<OptionalType<TypeDef<string>>>], [number, string | undefined]> = true;
```

Type-level extractor returning the TypeScript value type of a [`TypeDef`](#typedef), [`Contract`](#contract), or [`OptionalType`](#optionaltype) (including `undefined` for optional schemas). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `InferStruct`

```ts
import type { InferStruct, OptionalType, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<InferStruct<{ id: TypeDef<string>; note: OptionalType<TypeDef<string>> }>>, { readonly id: string; readonly note?: string }> = true;
```

Type-level extractor mapping a [`FieldSchemaMap`](#fieldschemamap) to its readonly object type with required and optional properties separated. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `NumberOpts`

```ts
import type { AnnotationsInput, NumberOpts } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<NumberOpts<"Count">>, Flat<AnnotationsInput & { readonly brand?: "Count" | undefined; readonly integer?: boolean | undefined; readonly min?: number | undefined; readonly max?: number | undefined; readonly exclusiveMin?: number | undefined; readonly exclusiveMax?: number | undefined }>> = true;
```

Options accepted by `t.number(opts?)` (and without `integer` by `t.int(opts?)`) on [`t`](spec-schema.md#t). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `OptionalType`

```ts
import type { OptionalType, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<OptionalType<TypeDef<string>>, { readonly kind: "optional"; readonly inner: TypeDef<string> }> = true;
```

Frozen wrapper AST returned by `t.optional(schema)` on [`t`](spec-schema.md#t) marking a struct or protocol field optional. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StringOpts`

```ts
import type { AnnotationsInput, StringOpts } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<StringOpts<"Id">>, Flat<AnnotationsInput & { readonly brand?: "Id" | undefined; readonly nonEmpty?: boolean | undefined; readonly maxLength?: number | undefined; readonly validator?: string | undefined }>> = true;
```

Options accepted by `t.string(opts?)` on [`t`](spec-schema.md#t), extending [`AnnotationsInput`](#annotationsinput) with `brand`, `nonEmpty`, `maxLength`, and `validator`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StructContract`

```ts
import type { Contract, FieldHandlesOf, InferStruct, StructContract, StructType, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; type F = { readonly a: TypeDef<string> }; export const check: Eq<Flat<StructContract<"c", F>>, Flat<Contract<"c", StructType<F>, InferStruct<F>> & { readonly fields: FieldHandlesOf<F>; field<K extends keyof F & string>(name: K): FieldHandlesOf<F>[K] }>> = true;
```

Frozen struct contract AST returned by `contract(name, fields, opts?)` in [`contract`](spec-schema.md#contract), adding `.fields` ([`FieldHandlesOf`](#fieldhandlesof)) and `.field(key)` to [`Contract`](#contract). See [Contract](../learn/02-protocols-and-needs.md#contract).

### `StructGuideOpts`

```ts
import type { FieldHandlesOf, Guide, StructGuideOpts, StructOpts, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<StructGuideOpts<{ a: TypeDef<string> }>>, Flat<Omit<StructOpts, "guide"> & { readonly guide?: Guide | ((fields: FieldHandlesOf<{ a: TypeDef<string> }>) => Guide) | undefined }>> = true;
```

Options accepted by `t.struct(fields, opts?)` on [`t`](spec-schema.md#t) and `contract(name, fields, opts?)` in [`contract`](spec-schema.md#contract), allowing `guide` as a [`Guide`](#guide) or a callback over [`FieldHandlesOf`](#fieldhandlesof). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StructOpts`

```ts
import type { AnnotationsInput, StructOpts } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<StructOpts>, Flat<AnnotationsInput & { readonly validator?: string | undefined }>> = true;
```

Base options for struct schemas extending [`AnnotationsInput`](#annotationsinput) with an optional `validator` id (`<namespace>/<name>/<version>`). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StructType`

```ts
import type { InferStruct, StructType, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; type F = { readonly a: TypeDef<string> }; export const check: Eq<Flat<StructType<F>>, Flat<TypeDef<InferStruct<F>> & { readonly shapeKind: "struct"; readonly fields: F }>> = true;
```

Frozen struct schema AST returned by `t.struct(fields, opts?)` on [`t`](spec-schema.md#t), carrying `fields` and inferring [`InferStruct`](#inferstruct)`<F>`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `TaggedGuideOpts`

```ts
import type { FieldHandlesOf, Guide, TaggedGuideOpts, TaggedOpts, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<TaggedGuideOpts<{ a: TypeDef<string> }, "kind">>, Flat<Omit<TaggedOpts, "guide" | "tag"> & { readonly tag?: "kind" | undefined; readonly guide?: Guide | ((fields: FieldHandlesOf<{ a: TypeDef<string> }>) => Guide) | undefined }>> = true;
```

Options accepted by `t.tagged(tagValue, fields, opts?)` on [`t`](spec-schema.md#t), specifying optional discriminant key `tag` (default `"_tag"`) and `guide` value or callback. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `TaggedOpts`

```ts
import type { StructOpts, TaggedOpts } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<TaggedOpts>, Flat<StructOpts & { readonly tag?: string | undefined }>> = true;
```

Base options for tagged struct schemas extending [`StructOpts`](#structopts) with optional discriminant key `tag`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `TaggedStructType`

```ts
import type { InferStruct, TaggedStructType, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; type F = { readonly a: TypeDef<string> }; export const check: Eq<Flat<TaggedStructType<"Ok", F, "_tag">>, Flat<TypeDef<InferStruct<F> & { readonly _tag: "Ok" }> & { readonly shapeKind: "tagged"; readonly tagKey: "_tag"; readonly tagValue: "Ok"; readonly fields: F }>> = true;
```

Frozen tagged-struct schema AST returned by `t.tagged(tagValue, fields, opts?)` on [`t`](spec-schema.md#t), injecting literal `[tagKey]: tagValue` into the inferred struct type. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `TypeDef`

```ts
import type { Infer, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: [Eq<keyof TypeDef<string> & string, "kind" | "node">, Eq<TypeDef<string>["kind"], "type">, Eq<Infer<TypeDef<string>>, string>] = [true, true, true];
```

Frozen schema AST returned by [`t`](spec-schema.md#t) builders, carrying a phantom TypeScript value type `T` extracted by [`Infer`](#infer). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `UnionMemberInput`

```ts
import type { AnyTaggedStruct, AnyUnionType, Contract, UnionMemberInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<UnionMemberInput, AnyTaggedStruct | AnyUnionType | Contract<string, AnyTaggedStruct, unknown, unknown> | Contract<string, AnyUnionType, unknown, unknown>> = true;
```

Member schema accepted in the non-empty tuple passed to `t.unionOf(members, opts?)` on [`t`](spec-schema.md#t): a tagged struct, a union, or a contract wrapping either. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `UnionOpts`

```ts
import type { AnnotationsInput, UnionOpts } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<UnionOpts>, Flat<AnnotationsInput & { readonly tag?: string | undefined }>> = true;
```

Options accepted by `t.union` and `t.unionOf` on [`t`](spec-schema.md#t), extending [`AnnotationsInput`](#annotationsinput) with optional discriminant key `tag` (default `"_tag"`). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `UnionType`

```ts
import type { AnyStructType, Infer, TypeDef, UnionType, VariantsOf } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; type U = UnionType<{ ok: { v: TypeDef<string> } }, "_tag">; export const check: [Eq<keyof U & string, "kind" | "node" | "shapeKind" | "tagKey" | "variants">, Eq<Pick<U, "kind" | "shapeKind" | "tagKey" | "variants">, { readonly kind: "type"; readonly shapeKind: "union"; readonly tagKey: "_tag"; readonly variants: Readonly<Record<string, AnyStructType>> }>, Eq<Flat<Infer<U>>, { readonly _tag: "ok"; readonly v: string }>, Eq<VariantsOf<U>, "ok">] = [true, true, true, true];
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
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: [Eq<keyof AnswerRef & string, "kind" | "name">, Eq<Pick<AnswerRef<string>, "kind" | "name">, { readonly kind: "answer-ref"; readonly name: string }>, Eq<AnswerRef<string> extends AnswerRef<number> ? true : false, false>] = [true, true, true];
```

Frozen authoring reference `{ kind: "answer-ref", name }` for field `name` of the step's paying answer; see [`fromAnswer`](spec-schema.md#fromanswer) for the constructor and compiled wire mapping. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `AnyArgRef`

```ts
import type { AnswerRef, AnyArgRef, CauseRef, CurrentCaseRef, FieldRef, LiteralRef, SeatRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyArgRef, FieldRef | AnswerRef | SeatRef | CauseRef | CurrentCaseRef | LiteralRef> = true;
```

Union of all six authoring value-ref ASTs ([`FieldRef`](#fieldref), [`AnswerRef`](#answerref), [`SeatRef`](#seatref), [`CauseRef`](#causeref), [`CurrentCaseRef`](#currentcaseref), [`LiteralRef`](#literalref)) lowered into compiled wire `ArgValue` expressions by [`compile`](spec-core.md#compile). See [Effect](../learn/02-protocols-and-needs.md#effect).

### `ArgInput`

```ts
import type { AnswerRef, ArgInput, CauseRef, CurrentCaseRef, FieldRef, LiteralRef, SeatRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ArgInput<string>, FieldRef<string, string> | FieldRef<string, string | undefined> | AnswerRef<string> | AnswerRef | SeatRef | CauseRef | CurrentCaseRef | LiteralRef | string> = true;
```

Value accepted for one check, action, message, or effect argument of type `T`. TypeScript constrains only [`FieldRef`](#fieldref) (`FieldRef<string, T>` or `FieldRef<string, T | undefined>`) and the direct JSON branch (`NonNullable<T>` only when `NonNullable<T> extends JsonValue`, rejecting a direct `null` even for `ArgInput<string | null>`). Bare [`AnswerRef`](#answerref), [`SeatRef`](#seatref), [`CauseRef`](#causeref), [`CurrentCaseRef`](#currentcaseref), and [`LiteralRef`](#literalref) are unconstrained by `T` at compile time (for example `literal(42)` or `literal(null)` is accepted as `ArgInput<string>`), regardless of what the resolved argument must satisfy at runtime. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `ArgMapInput`

```ts
import type { ArgInput, ArgMapInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ArgMapInput<{ readonly repo: string; readonly count: number }>, { readonly repo: ArgInput<string>; readonly count: ArgInput<number> }> = true;
```

Mapped type wrapping every property of a record type `T` in [`ArgInput`](#arginput) for structured step arguments. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `CauseRef`

```ts
import type { CauseRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CauseRef, { readonly kind: "cause-ref"; readonly part: "fact" }> = true;
```

Frozen authoring reference `{ kind: "cause-ref", part: "fact" }` for the causing trail fact id; see [`cause`](spec-schema.md#cause) for the `cause.fact` handle and compiled wire mapping. See [Trail](../learn/01-why-telar.md#trail).

### `CurrentCaseRef`

```ts
import type { CurrentCaseRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: [Eq<keyof CurrentCaseRef & string, "kind" | "part">, Eq<Pick<CurrentCaseRef, "kind" | "part">, { readonly kind: "case-ref"; readonly part: "id" }>, Eq<{ readonly kind: "case-ref"; readonly part: "id" } extends CurrentCaseRef ? true : false, false>] = [true, true, true];
```

Opaque frozen authoring reference for the id of the running case, branded with a private symbol so unbranded `{ kind: "case-ref", part: "id" }` objects do not satisfy `CurrentCaseRef` and remain JSON literals; see [`currentCase`](spec-schema.md#currentcase) for the `currentCase.id` handle and compiled wire mapping. See [Case](../learn/01-why-telar.md#case).

### `EngineByFieldOpts`

```ts
import type { EngineByFieldOpts, FieldRef, JsonValue } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<EngineByFieldOpts, { readonly field: string | FieldRef; readonly values: Readonly<Record<string, JsonValue>>; readonly default: JsonValue }> = true;
```

Options accepted by `engine.byField(schema, opts)` on [`engine`](spec-schema.md#engine), mapping another open-data `field`'s string values to initial JSON values with a fallback `default`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `EngineDigestOpts`

```ts
import type { EngineDigestOpts } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<EngineDigestOpts, { readonly allowFromParentEffect?: boolean | undefined }> = true;
```

Options accepted by `engine.digestOf(schema, sourceField, opts?)` on [`engine`](spec-schema.md#engine), toggling `allowFromParentEffect` (default `false`). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `EngineFieldDef`

```ts
import type { EngineFieldDef, EngineManagedFieldPolicy, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<EngineFieldDef<TypeDef<string>>, { readonly kind: "engine-field"; readonly schema: TypeDef<string>; readonly policy?: EngineManagedFieldPolicy }> = true;
```

Frozen engine-managed case-field wrapper returned by [`engine`](spec-schema.md#engine) (and `engine.byField`, `engine.fromPredecessor`, `engine.digestOf`) for use inside [`fields`](spec-schema.md#fields). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `EngineFieldOpts`

```ts
import type { EngineFieldOpts, JsonValue } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<EngineFieldOpts, { readonly default?: JsonValue | undefined; readonly allowFromParentEffect?: boolean | undefined }> = true;
```

Options accepted by `engine(schema, opts?)` on [`engine`](spec-schema.md#engine), attaching an engine-managed field policy with optional `default` and `allowFromParentEffect`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `FieldRef`

```ts
import type { FieldRef, Infer } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: [Eq<keyof FieldRef<"x", string> & string, "kind" | "name">, Eq<Pick<FieldRef<"x", string>, "kind" | "name">, { readonly kind: "field"; readonly name: "x" }>, Eq<Infer<FieldRef<"x", string>>, string>] = [true, true, true];
```

Frozen authoring reference `{ kind: "field", name }` created by [`field`](spec-schema.md#field), [`fields`](spec-schema.md#fields), or [`contract`](spec-schema.md#contract) for case or contract field `name`; see [`field`](spec-schema.md#field) for the compiled wire mapping. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `FieldTable`

```ts
import type { EngineFieldDef, FieldRef, FieldTable, TypeDef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type FT = FieldTable<{ title: TypeDef<string>; round: EngineFieldDef<TypeDef<number>> }>; export const check: [Eq<keyof FT & string, "title" | "round">, Eq<Pick<FT, "title" | "round">, { readonly title: FieldRef<"title", string>; readonly round: FieldRef<"round", number> }>] = [true, true];
```

Frozen table of typed [`FieldRef`](#fieldref) handles returned by [`fields`](spec-schema.md#fields) for a protocol's case data, preserving inferred types across required, optional, and [`EngineFieldDef`](#enginefielddef) entries. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `LiteralRef`

```ts
import type { LiteralRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<LiteralRef<"ok">, { readonly kind: "literal-ref"; readonly value: "ok" }> = true;
```

Frozen authoring wrapper `{ kind: "literal-ref", value }` for an explicit JSON literal (including `null` or objects carrying a ref-like `kind`); see [`literal`](spec-schema.md#literal) for the constructor and compiled wire mapping. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `ProtocolFieldEntry`

```ts
import type { AnyFieldSchemaEntry, EngineFieldDef, ProtocolFieldEntry } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ProtocolFieldEntry, AnyFieldSchemaEntry | EngineFieldDef> = true;
```

One entry in a [`ProtocolFieldMap`](#protocolfieldmap) passed to [`fields`](spec-schema.md#fields): either an [`AnyFieldSchemaEntry`](#anyfieldschemaentry) or an [`EngineFieldDef`](#enginefielddef). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `ProtocolFieldMap`

```ts
import type { ProtocolFieldEntry, ProtocolFieldMap } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ProtocolFieldMap, Readonly<Record<string, ProtocolFieldEntry>>> = true;
```

Readonly record mapping case field names to [`ProtocolFieldEntry`](#protocolfieldentry) definitions, passed to [`fields`](spec-schema.md#fields). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `RecordInput`

```ts
import type { ArgInput, RecordInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RecordInput<{ readonly a: string }>, ArgInput<{ readonly a: string }> | { readonly a: ArgInput<string> }> = true;
```

Value accepted by [`set`](spec-core.md#set) and [`append`](spec-core.md#append): either an [`ArgInput`](#arginput)`<T>` or, for struct targets, a field-wise object of [`ArgInput`](#arginput) entries. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `SeatRef`

```ts
import type { SeatRef } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SeatRef, { readonly kind: "seat-ref"; readonly part: "id" | "role" }> = true;
```

Frozen authoring reference `{ kind: "seat-ref", part: "id" | "role" }` for the acting seat's id or role; see [`seat`](spec-schema.md#seat) for the `seat.id` / `seat.role` handles and compiled wire mapping. See [Seat](../learn/03-roles-seats-and-views.md#seat).

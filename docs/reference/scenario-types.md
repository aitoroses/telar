# Scenario types

TypeScript types exported by `telar/scenario` for building, typing, and validating `telar.scenario/1` [scenarios](../learn/05-versions-and-queries.md#scenario). Value constructors and templates live in [Scenario values](scenario.md).

## Wire envelope and builder

### `TelarScenarioV1`
```ts
import type { ConfigInput, ScenarioStepV1, TelarScenarioV1, WorldConfig } from "telar/scenario"; import type { TelarSpecV1 } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<TelarScenarioV1, { readonly format: "telar.scenario/1"; readonly id: string; readonly title: string; readonly stories?: readonly string[]; readonly spec: string | TelarSpecV1; readonly config?: ConfigInput; readonly world?: WorldConfig; readonly steps: readonly ScenarioStepV1[] }> = true;
```
Root `telar.scenario/1` document emitted by [`scenario`](scenario.md#scenario)`.build()` and executed by [`telar test`](cli.md#telar-test) and [`telar explore`](cli.md#telar-explore); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ScenarioInit`
```ts
import type { ConfigInput, ScenarioInit, SpecInput, WorldConfig } from "telar/scenario"; import type { NonEmpty } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ScenarioInit, { readonly id: string; readonly title: string; readonly spec: SpecInput; readonly stories?: NonEmpty<string> | undefined; readonly config?: ConfigInput | undefined; readonly world?: WorldConfig | undefined }> = true;
```
Initialization options (`id`, `title`, `spec`, optional `stories`, `config`, `world`) passed to [`scenario`](scenario.md#scenario); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ScenarioStepV1`
```ts
import type { ScenarioStepV1 } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ScenarioStepV1, { readonly note?: string; readonly input: Readonly<Record<string, unknown>>; readonly bind?: Readonly<Record<string, Readonly<Record<string, unknown>>>>; readonly expect?: Readonly<Record<string, unknown>> }> = true;
```
Compiled wire step inside [`TelarScenarioV1`](#telarscenariov1)`.steps` carrying `input`, optional `note`, `bind`, and `expect`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ScenarioIssue`
```ts
import type { ScenarioIssue } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ScenarioIssue, { readonly path: string; readonly message: string }> = true;
```
Structured compile issue (`path`, `message`) stored in [`ScenarioCompileError`](scenario.md#scenariocompileerror)`.issues`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ScenarioBuilder`
```ts
import type { ScenarioBuilder, TelarScenarioV1 } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<[keyof ScenarioBuilder, ReturnType<ScenarioBuilder["build"]>], ["world" | "config" | "open" | "openUnbound" | "bindSeat" | "closeSeat" | "runnerReport" | "roleAvailability" | "answer" | "message" | "read" | "worldEvent" | "clock" | "cancel" | "wait" | "withdraw" | "adopt" | "extension" | "withScope" | "build", TelarScenarioV1]> = true;
```
Fluent immutable builder returned by [`scenario`](scenario.md#scenario) tracking case (`C`), seat (`S`), message (`M`), and source (`Src`) type maps through `.build()`; see [Scenario](../learn/05-versions-and-queries.md#scenario).

## Reference handles and inputs

### `NamedProtocolRef`
```ts
import type { NamedProtocolRef } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NamedProtocolRef<"work">, { readonly kind: "protocol" | "protocol-ref"; readonly name: "work" }> = true;
```
Structural handle accepted in [`ProtocolInput`](#protocolinput) for [`protocol`](spec-core.md#protocol) and [`protocolRef`](spec-core.md#protocolref) values; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ProtocolInput`
```ts
import type { NamedProtocolRef, ProtocolInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ProtocolInput<"work">, "work" | NamedProtocolRef<"work">> = true;
```
Protocol identifier accepted by scenario steps: either a protocol name string or a [`NamedProtocolRef`](#namedprotocolref); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `NamedRoleRef`
```ts
import type { NamedRoleRef } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NamedRoleRef<"lead">, { readonly kind: "role"; readonly name: "lead" }> = true;
```
Structural handle accepted in [`RoleInput`](#roleinput) for [`role`](spec-core.md#role) values; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `RoleInput`
```ts
import type { NamedRoleRef, RoleInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RoleInput<"lead">, "lead" | NamedRoleRef<"lead">> = true;
```
Role identifier accepted by scenario steps: either a role name string or a [`NamedRoleRef`](#namedroleref); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `NamedMessageRef`
```ts
import type { NamedMessageRef } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NamedMessageRef<"ask">, { readonly kind: "message-kind"; readonly name: "ask" }> = true;
```
Structural handle accepted in [`MessageKindInput`](#messagekindinput) for [`message`](spec-core.md#message) values; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `MessageKindInput`
```ts
import type { MessageKindInput, NamedMessageRef } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<MessageKindInput<"ask">, "ask" | NamedMessageRef<"ask">> = true;
```
Message-kind identifier accepted by scenario steps: either a message-kind name string or a [`NamedMessageRef`](#namedmessageref); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `NamedCheckRef`
```ts
import type { NamedCheckRef } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NamedCheckRef<"ci.green">, { readonly kind: "check"; readonly id: "ci.green" }> = true;
```
Structural handle accepted in [`CheckInput`](#checkinput) for [`check`](spec-core.md#check) values; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `CheckInput`
```ts
import type { CheckInput, NamedCheckRef } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CheckInput<"ci.green">, "ci.green" | NamedCheckRef<"ci.green">> = true;
```
Check identifier accepted by scenario events and expectations: either a check id string or a [`NamedCheckRef`](#namedcheckref); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `NamedContractRef`
```ts
import type { NamedContractRef } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NamedContractRef<"reply">, { readonly kind: "contract"; readonly name: "reply" }> = true;
```
Structural handle accepted in [`ShapeInput`](#shapeinput) for [`contract`](spec-schema.md#contract) values; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ShapeInput`
```ts
import type { NamedContractRef, ShapeInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ShapeInput<"reply">, "reply" | NamedContractRef<"reply">> = true;
```
Contract shape identifier accepted in debt expectations and scripted replies: either a schema name string or a [`NamedContractRef`](#namedcontractref); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `SpecInput`
```ts
import type { SpecInput } from "telar/scenario"; import type { Installation, TelarSpecV1 } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SpecInput, string | TelarSpecV1 | Installation> = true;
```
Spec source accepted by [`ScenarioInit`](#scenarioinit) and [`AdoptInput`](#adoptinput): relative spec path, compiled [`TelarSpecV1`](spec-wire-types.md#telarspecv1), or [`Installation`](spec-types.md#installation); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ConfigInput`
```ts
import type { ConfigInput } from "telar/scenario"; import type { JsonObject } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ConfigInput, string | JsonObject> = true;
```
Installation configuration accepted by [`ScenarioInit`](#scenarioinit) and `.config(...)`: relative file path or inline [`JsonObject`](spec-wire-types.md#jsonobject); see [Scenario](../learn/05-versions-and-queries.md#scenario).

## Alias and binding types

### `EmptyBindings`
```ts
import type { EmptyBindings } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<keyof EmptyBindings & string, never> = true; export const empty: EmptyBindings = {}; export const asRec: Record<string, string> = empty;
```
Initial empty alias map used as the default `C`, `S`, and `M` type parameters on [`ScenarioBuilder`](#scenariobuilder); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `LiteralAlias`
```ts
import type { LiteralAlias } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<[LiteralAlias<"$a", "$b">, LiteralAlias<"$b", "$b">, LiteralAlias<"a">, LiteralAlias<"$">], ["$a", never, never, never]> = true;
```
Compile-time validator resolving to `A` only when `A` is a single non-empty `$`-prefixed string literal not already in `Existing`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `AllAliases`
```ts
import type { AllAliases } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AllAliases<{ $c: "w" }, { $s: "lead" }, { $m: "ask" }>, "$c" | "$s" | "$m"> = true;
```
Union of all currently declared case, seat, and message `$alias` string keys across `C`, `S`, and `M`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `CaseBindingDescriptor`
```ts
import type { CaseBindingDescriptor, ProtocolInput, RoleInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CaseBindingDescriptor<{ $p: "root" }, "child">, { readonly kind: "case"; readonly protocol: ProtocolInput<"child">; readonly parent?: "$p" | undefined; readonly forRole?: RoleInput | undefined; readonly scope?: string | undefined; readonly index?: number | undefined }> = true;
```
Step `bind` descriptor produced by [`bindCase`](scenario.md#bindcase) matching a newly opened case by protocol and optional parent, role, scope, or index; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `SeatBindingDescriptor`
```ts
import type { RoleInput, SeatBindingDescriptor } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SeatBindingDescriptor<{ $c: "w" }, "lead">, { readonly kind: "seat"; readonly role: RoleInput<"lead">; readonly case?: "$c" | undefined; readonly scope?: string | undefined; readonly index?: number | undefined }> = true;
```
Step `bind` descriptor produced by [`bindSeatRef`](scenario.md#bindseatref) matching a seat by role and optional case, scope, or index; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `MessageBindingDescriptor`
```ts
import type { MessageBindingDescriptor, MessageKindInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<MessageBindingDescriptor<{ $c: "w" }, "ask">, { readonly kind: "message"; readonly messageKind: MessageKindInput<"ask">; readonly case?: "$c" | undefined; readonly index?: number | undefined }> = true;
```
Step `bind` descriptor produced by [`bindMessage`](scenario.md#bindmessage) matching an emitted message by kind and optional case or index; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `StepBindingDescriptor`
```ts
import type { CaseBindingDescriptor, MessageBindingDescriptor, SeatBindingDescriptor, StepBindingDescriptor } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<StepBindingDescriptor<{ $c: "w" }>, CaseBindingDescriptor<{ $c: "w" }> | SeatBindingDescriptor<{ $c: "w" }> | MessageBindingDescriptor<{ $c: "w" }>> = true;
```
Union of case, seat, and message descriptors allowed as values inside [`StepBindMap`](#stepbindmap); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `StepBindMap`
```ts
import type { StepBindingDescriptor, StepBindMap } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<StepBindMap<{ $c: "w" }>, Readonly<Record<string, StepBindingDescriptor<{ $c: "w" }>>>> = true;
```
Readonly map from `$alias` names to [`StepBindingDescriptor`](#stepbindingdescriptor) entries supplied on step `bind` options; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `LiteralBindMap`
```ts
import type { CaseBindingDescriptor, LiteralBindMap } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Good = { readonly $c2: CaseBindingDescriptor<{ $c1: "w" }, "sub"> }; type Dup = { readonly $c1: CaseBindingDescriptor<{ $c1: "w" }, "sub"> }; export const check: Eq<[LiteralBindMap<{ $c1: "w" }, Good>, LiteralBindMap<{ $c1: "w" }, Dup>], [Good, never]> = true;
```
Compile-time validator resolving to `Bind` only when every key is a required literal `$alias` not colliding with existing case, seat, or message aliases; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `BoundCasesFrom`
```ts
import type { BoundCasesFrom, CaseBindingDescriptor, SeatBindingDescriptor } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<BoundCasesFrom<{ readonly $c: CaseBindingDescriptor<Record<string, string>, "sub">; readonly $s: SeatBindingDescriptor<Record<string, string>, "lead"> }>, { readonly $c: "sub" }> = true;
```
Extracts the new case-alias to protocol-name map introduced by a step `bind` object; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `BoundSeatsFrom`
```ts
import type { BoundSeatsFrom, CaseBindingDescriptor, SeatBindingDescriptor } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<BoundSeatsFrom<{ readonly $c: CaseBindingDescriptor<Record<string, string>, "sub">; readonly $s: SeatBindingDescriptor<Record<string, string>, "lead"> }>, { readonly $s: "lead" }> = true;
```
Extracts the new seat-alias to role-name map introduced by a step `bind` object; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `BoundMessagesFrom`
```ts
import type { BoundMessagesFrom, CaseBindingDescriptor, MessageBindingDescriptor } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<BoundMessagesFrom<{ readonly $c: CaseBindingDescriptor<Record<string, string>, "sub">; readonly $m: MessageBindingDescriptor<Record<string, string>, "ask"> }>, { readonly $m: "ask" }> = true;
```
Extracts the new message-alias to message-kind map introduced by a step `bind` object; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ScopeAliasMap`
```ts
import type { ScopeAliasMap } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ScopeAliasMap<{ $c1: "work" }, { readonly $c: "$c1" }>, { readonly $c: "work" }> = true;
```
Maps local alias keys declared in `.withScope(...)` onto the outer alias types from `Outer`; see [Scenario](../learn/05-versions-and-queries.md#scenario).

## World configuration and stubs

### `WorldConfig`
```ts
import type { ActionStub, CheckStub, NetworkStub, ProcessStub, ScriptedSeatReply, WorldConfig } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<WorldConfig, { readonly clockStart?: string | undefined; readonly checks?: Readonly<Record<string, CheckStub>> | undefined; readonly actions?: Readonly<Record<string, ActionStub>> | undefined; readonly network?: readonly NetworkStub[] | undefined; readonly process?: readonly ProcessStub[] | undefined; readonly seats?: Readonly<Record<string, readonly ScriptedSeatReply[]>> | undefined; readonly extensions?: Readonly<Record<string, unknown>> | undefined }> = true;
```
Declarative fake world passed in [`ScenarioInit`](#scenarioinit)`.world` or `.world(...)` configuring clock start, check/action/network/process stubs, scripted seat replies, and extensions; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `CheckStub`
```ts
import type { CheckStub } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CheckStub, { readonly default?: boolean | undefined; readonly byArgs?: readonly { readonly match: Readonly<Record<string, unknown>>; readonly ok: boolean; readonly hint?: string | undefined }[] | undefined }> = true;
```
Fake-world stub for a check inside [`WorldConfig`](#worldconfig)`.checks` specifying a `default` boolean and optional `byArgs` match rules; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ActionStub`
```ts
import type { ActionStub } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ActionStub, { readonly returns?: Readonly<Record<string, unknown>> | undefined; readonly returnsSequence?: readonly Readonly<Record<string, unknown>>[] | undefined; readonly byArgs?: readonly { readonly match: Readonly<Record<string, unknown>>; readonly returns: Readonly<Record<string, unknown>> }[] | undefined }> = true;
```
Fake-world stub for an action inside [`WorldConfig`](#worldconfig)`.actions` returning a fixed object, a sequence of responses, or argument-matched outputs; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `NetworkStub`
```ts
import type { NetworkStub } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NetworkStub, { readonly scheme?: "http" | "https" | undefined; readonly authority?: string | undefined; readonly method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD"; readonly path: string; readonly status: number; readonly body: unknown }> = true;
```
HTTP response stub inside [`WorldConfig`](#worldconfig)`.network` answering `powers.network` calls during scenario execution; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ProcessStub`
```ts
import type { ProcessStub } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ProcessStub, { readonly executable: string; readonly args?: readonly string[] | undefined; readonly stdin?: string | undefined; readonly exitCode?: number | undefined; readonly stdout: string; readonly stderr?: string | undefined }> = true;
```
Subprocess response stub inside [`WorldConfig`](#worldconfig)`.process` answering `powers.process` calls during scenario execution; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ScriptedSeatReply`
```ts
import type { ScriptedSeatReply, ShapeInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ScriptedSeatReply, { readonly onCase?: string | undefined; readonly onShape?: ShapeInput | undefined; readonly payload: Readonly<Record<string, unknown>> }> = true;
```
Scripted answer entry inside [`WorldConfig`](#worldconfig)`.seats` supplying an automatic `payload` optionally filtered by `onCase` or `onShape`; see [Scenario](../learn/05-versions-and-queries.md#scenario).

## Step inputs and options

### `OpenInput`
```ts
import type { OpenInput, ProtocolInput, RoleInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<OpenInput<{ $p: "root" }, "work">, { readonly protocol: ProtocolInput<"work">; readonly data?: Readonly<Record<string, unknown>> | undefined; readonly parent?: "$p" | undefined; readonly forRole?: RoleInput | undefined; readonly scope?: string | undefined }> = true;
```
Input payload for `.open(...)` and `.openUnbound(...)` steps opening a case with optional `data`, `parent`, `forRole`, and `scope`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `BindSeatInput`
```ts
import type { BindSeatInput, ProtocolInput, RoleInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<BindSeatInput<{ $c: "w" }, "lead">, { readonly labels?: Readonly<Record<string, string>> | undefined } & ({ readonly binding: "case"; readonly role: RoleInput<"lead">; readonly case: "$c" } | { readonly binding: "all"; readonly role: RoleInput<"lead"> } | { readonly binding: "field"; readonly role: RoleInput<"lead">; readonly field: string; readonly value: string } | { readonly binding: "ancestor"; readonly role: RoleInput<"lead">; readonly protocol: ProtocolInput; readonly case: "$c" })> = true;
```
Input payload for `.bindSeat(...)` binding a seat to a `case`, `all`, `field` value, or `ancestor` protocol with optional `labels`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `RoleAvailabilityInput`
```ts
import type { RoleAvailabilityInput, RoleInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RoleAvailabilityInput, { readonly role: RoleInput; readonly available: boolean; readonly reason?: string | undefined }> = true;
```
Input payload for `.roleAvailability(...)` marking a role available or away with an optional `reason`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `WorldEventInput`
```ts
import type { WorldEventInput, CheckInput } from "telar/scenario"; import type { Evidence } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Base = { readonly kind: "check"; readonly check: CheckInput; readonly args: Readonly<Record<string, unknown>>; readonly ok: boolean }; export const check: Eq<WorldEventInput<"sched">, (Base & { readonly hint?: string | undefined; readonly evidence?: undefined }) | (Base & { readonly evidence: Evidence; readonly hint?: undefined }) | { readonly kind: "source"; readonly instance: "sched" }> = true;
```
Input payload for `.worldEvent(...)` injecting either a check observation (with optional `hint` or `evidence`) or a `source` poll for a configured source instance; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `AnswerInput`
```ts
import type { AnswerInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnswerInput<{ $c: "w" }, { $s: "lead" }, { $m: "ask" }>, { readonly case: "$c"; readonly seat: "$s"; readonly message?: "$m" | undefined; readonly payload: Readonly<Record<string, unknown>> }> = true;
```
Input payload for `.answer(...)` submitting a seat's answer `payload` on a case or optional `message` ack debt; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `RunnerReportInput`
```ts
import type { RunnerReportInput } from "telar/scenario"; import type { RunnerReport } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerReportInput<{ $s: "lead" }>, { readonly seat: "$s"; readonly report: RunnerReport }> = true;
```
Input payload for `.runnerReport(...)` recording a [`RunnerReport`](runners.md#runnerreport) for a bound seat; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `MessageInput`
```ts
import type { MessageInput, MessageKindInput, RoleInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<MessageInput<{ $c: "w" }, { $s: "lead" }>, { readonly case: "$c"; readonly seat: "$s"; readonly toRole: RoleInput; readonly messageKind: MessageKindInput; readonly payload: Readonly<Record<string, unknown>> }> = true;
```
Input payload for `.message(...)` recording a seat-sent message to `toRole` with `messageKind` and `payload`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ReadInput`
```ts
import type { ReadInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ReadInput<{ $s: "lead" }, { $m: "ask" }>, { readonly seat: "$s"; readonly message: "$m" }> = true;
```
Input payload for `.read(...)` marking a bound `message` read by a bound `seat`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ClockInput`
```ts
import type { ClockInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ClockInput, { readonly at: string; readonly advanceMs?: never } | { readonly advanceMs: number; readonly at?: never }> = true;
```
Input payload for `.clock(...)` moving the fake clock either to an ISO-UTC `at` timestamp or forward by `advanceMs` milliseconds; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `CancelInput`
```ts
import type { CancelInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CancelInput<{ $c: "w" }>, { readonly case: "$c"; readonly reason: string }> = true;
```
Input payload for `.cancel(...)` cancelling a bound case with a `reason`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `WaitTargetInput`
```ts
import type { CheckInput, WaitTargetInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<WaitTargetInput<{ $c: "w" }>, { readonly kind: "case"; readonly case: "$c" } | { readonly kind: "check"; readonly check: CheckInput; readonly args?: Readonly<Record<string, unknown>> | undefined }> = true;
```
One target inside [`WaitInput`](#waitinput)`.targets`: either an open bound case or an observed check with optional arguments; see [Scenario](../learn/05-versions-and-queries.md#scenario) and [`telar wait`](cli.md#telar-wait).
### `WaitInput`
```ts
import type { WaitInput, WaitTargetInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<WaitInput<{ $c: "w" }, { $s: "lead" }>, { readonly case: "$c"; readonly seat: "$s"; readonly targets: readonly WaitTargetInput<{ $c: "w" }>[]; readonly reason?: string | undefined }> = true;
```
Input payload for `.wait(...)` recording a seat-declared wait on a bound case with `targets` and an optional `reason`; see [Scenario](../learn/05-versions-and-queries.md#scenario) and [`telar wait`](cli.md#telar-wait).
### `WithdrawInput`
```ts
import type { WithdrawInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<WithdrawInput<{ $c: "w" }, { $s: "lead" }>, { readonly case: "$c"; readonly seat: "$s"; readonly reason?: string | undefined }> = true;
```
Input payload for `.withdraw(...)` withdrawing a bound case as a bound seat with an optional `reason`; see [Scenario](../learn/05-versions-and-queries.md#scenario) and [`telar withdraw`](cli.md#telar-withdraw).
### `AdoptInput`
```ts
import type { AdoptInput, SpecInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AdoptInput, { readonly spec: SpecInput; readonly migration?: Readonly<Record<string, unknown>> | undefined }> = true;
```
Input payload for `.adopt(...)` adopting a new [`SpecInput`](#specinput) with an optional `migration` map; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `NamespacedInput`
```ts
import type { NamespacedInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<NamespacedInput, { readonly kind: `${string}.${string}`; readonly [key: string]: unknown }> = true;
```
Input payload for `.extension(...)` steps invoking a dotted namespaced extension input; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `StepOptions`
```ts
import type { EmptyBindings, ExactStepExpect, StepExpect, StepOptions } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type E = StepExpect<{ $c: "w" }, { $s: "lead" }, EmptyBindings>; export const check: Eq<StepOptions<{ $c: "w" }, { $s: "lead" }, EmptyBindings, E>, { readonly id?: string | undefined; readonly note?: string | undefined; readonly bind?: never; readonly expect?: ExactStepExpect<{ $c: "w" }, { $s: "lead" }, E, EmptyBindings> | undefined }> = true;
```
Step metadata and expectation options (`id`, `note`, `expect`) for steps that do not bind new aliases; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `BindStepOptions`
```ts
import type { BindStepOptions, BoundCasesFrom, BoundMessagesFrom, BoundSeatsFrom, CaseBindingDescriptor, EmptyBindings, ExactStepExpect, LiteralBindMap, StepExpect } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type C = { $c1: "w" }; type S = { $s1: "lead" }; type B = { readonly $c2: CaseBindingDescriptor<C, "sub"> }; type E = StepExpect<C & BoundCasesFrom<B>, S & BoundSeatsFrom<B>, EmptyBindings & BoundMessagesFrom<B>>; export const check: Eq<BindStepOptions<C, S, EmptyBindings, B, E>, { readonly id?: string | undefined; readonly note?: string | undefined; readonly bind: LiteralBindMap<C, B, S, EmptyBindings>; readonly expect?: ExactStepExpect<C & BoundCasesFrom<B>, S & BoundSeatsFrom<B>, E, EmptyBindings & BoundMessagesFrom<B>> | undefined }> = true;
```
Step options combining a required [`LiteralBindMap`](#literalbindmap) with optional `id`, `note`, and post-bind `expect`; see [Scenario](../learn/05-versions-and-queries.md#scenario).

## Expectation types

### `CasePhase`
```ts
import type { CasePhase } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CasePhase, "open" | "final-pending-effects" | "closed" | "cancelled"> = true;
```
Case lifecycle phases asserted in [`StepExpect`](#stepexpect)`.phases`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `DebtReason`
```ts
import type { DebtReason } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<DebtReason, "bound-reached"> = true;
```
Reason marker (`"bound-reached"`) asserted on [`DebtExpect`](#debtexpect) and [`SeatDebtExpect`](#seatdebtexpect); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `FieldProblemExpect`
```ts
import type { FieldProblemExpect } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<FieldProblemExpect, { readonly path: string; readonly code: string; readonly fix?: string | undefined }> = true;
```
Expected field-validation refusal (`path`, `code`, optional `fix`) inside [`ResultExpect`](#resultexpect)`.fields`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ResultExpect`
```ts
import type { FieldProblemExpect, ResultExpect } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ResultExpect, { readonly ok?: boolean | undefined; readonly code?: string | undefined; readonly reasonContains?: string | undefined; readonly fields?: readonly FieldProblemExpect[] | undefined }> = true;
```
Step outcome assertion in [`StepExpect`](#stepexpect)`.result` checking `ok`, refusal `code`, `reasonContains`, and `fields`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `FieldInstructionExpect`
```ts
import type { FieldInstructionExpect } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<FieldInstructionExpect, { readonly path: string; readonly description?: string | undefined; readonly kind?: string | undefined; readonly required?: boolean | undefined; readonly audience?: "person" | "agent" | undefined }> = true;
```
Expected draft-field metadata (`path`, optional `description`, `kind`, `required`, `audience`) inside [`DebtExpect`](#debtexpect)`.instructions`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `DebtExpect`
```ts
import type { DebtExpect, DebtReason, FieldInstructionExpect, ShapeInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<DebtExpect<"$m">, { readonly message?: "$m" | undefined; readonly shape: ShapeInput; readonly scope?: string | undefined; readonly variants?: readonly string[] | undefined; readonly reason?: DebtReason | undefined; readonly instructions?: { readonly fields?: readonly FieldInstructionExpect[] | undefined } | undefined }> = true;
```
Expected open debt for a role on a case (`shape`, optional `message`, `scope`, `variants`, `reason`, `instructions`); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `RoleDebtExpect`
```ts
import type { DebtExpect, RoleDebtExpect } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RoleDebtExpect<"$m">, DebtExpect<"$m"> | readonly DebtExpect<"$m">[]> = true;
```
Single [`DebtExpect`](#debtexpect) or array of debts expected for one role in [`StepExpect`](#stepexpect)`.debts`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `SeatDebtExpect`
```ts
import type { DebtReason, SeatDebtExpect, ShapeInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SeatDebtExpect<"$c">, { readonly case: "$c"; readonly shape: ShapeInput; readonly reason?: DebtReason | undefined }> = true;
```
Expected debt entry (`case`, `shape`, optional `reason`) listed for a bound seat in [`StepExpect`](#stepexpect)`.seatDebts`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ViewExpect`
```ts
import type { ViewExpect } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ViewExpect<"$c">, { readonly visibleCases?: readonly "$c"[] | undefined; readonly hiddenCases?: readonly "$c"[] | undefined; readonly caseData?: Readonly<Partial<Record<"$c", Readonly<Record<string, unknown>>>>> | undefined; readonly guides?: Readonly<Partial<Record<"$c", readonly string[]>>> | undefined }> = true;
```
Seat-visibility expectation inside [`StepExpect`](#stepexpect)`.views` asserting `visibleCases`, `hiddenCases`, `caseData`, and `guides`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `TrailMatcher`
```ts
import type { TrailMatcher } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<TrailMatcher<"$c", "$s">, { readonly kind?: string | undefined; readonly case?: "$c" | undefined; readonly seat?: "$s" | undefined; readonly parent?: "$c" | undefined; readonly child?: "$c" | undefined; readonly [key: string]: unknown }> = true;
```
Partial trail-fact pattern matching `kind`, `case`, `seat`, `parent`, `child`, and arbitrary payload properties in [`TrailExpect`](#trailexpect); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `CountExpect`
```ts
import type { CountExpect, TrailMatcher } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CountExpect<"$c", "$s">, { readonly match: TrailMatcher<"$c", "$s">; readonly equals: number }> = true;
```
Exact count assertion (`match`, `equals`) inside [`TrailExpect`](#trailexpect)`.counts`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `TrailExpect`
```ts
import type { CountExpect, TrailExpect, TrailMatcher } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<TrailExpect<"$c", "$s">, { readonly scope?: "step" | "all" | undefined; readonly contains?: readonly TrailMatcher<"$c", "$s">[] | undefined; readonly sequence?: readonly TrailMatcher<"$c", "$s">[] | undefined; readonly counts?: readonly CountExpect<"$c", "$s">[] | undefined; readonly absent?: readonly TrailMatcher<"$c", "$s">[] | undefined }> = true;
```
Trail assertions (`scope`, `contains`, `sequence`, `counts`, `absent`) checked after a step; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `WorldExpect`
```ts
import type { CheckInput, TrailExpect, WorldExpect } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<WorldExpect, { readonly awaitedChecks?: readonly { readonly check: CheckInput; readonly args: Readonly<Record<string, unknown>> }[] | undefined; readonly calls?: Omit<TrailExpect, "sequence"> | undefined }> = true;
```
World-state assertions inside [`StepExpect`](#stepexpect)`.world` checking `awaitedChecks` and recorded action/world `calls`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `StepExpect`
```ts
import type { CasePhase, ResultExpect, RoleDebtExpect, SeatDebtExpect, StepExpect, TrailExpect, ViewExpect, WorldExpect } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<StepExpect<{ $c: "w" }, { $s: "lead" }, { $m: "ask" }>, { readonly result?: ResultExpect | undefined; readonly states?: Readonly<Partial<Record<"$c", string>>> | undefined; readonly phases?: Readonly<Partial<Record<"$c", CasePhase>>> | undefined; readonly data?: Readonly<Partial<Record<"$c", Readonly<Record<string, unknown>>>>> | undefined; readonly debts?: Readonly<Partial<Record<"$c", Readonly<Record<string, RoleDebtExpect<"$m">>>>>> | undefined; readonly seatDebts?: Readonly<Partial<Record<"$s", readonly SeatDebtExpect<"$c">[]>>> | undefined; readonly views?: Readonly<Partial<Record<"$s", ViewExpect<"$c">>>> | undefined; readonly trail?: TrailExpect<"$c", "$s"> | undefined; readonly world?: WorldExpect | undefined; readonly extensions?: Readonly<Record<string, unknown>> | undefined }> = true;
```
Full step expectation shape checking `result`, `states`, `phases`, `data`, `debts`, `seatDebts`, `views`, `trail`, `world`, and `extensions`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `ExactStepExpect`
```ts
import type { EmptyBindings, ExactStepExpect } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Good = { readonly states: { readonly $c: "open" } }; export const check: Eq<ExactStepExpect<{ $c: "w" }, EmptyBindings, Good>, Good & { readonly states: { readonly $c: "open" } }> = true;
```
Type-level constraint rejecting undeclared `$alias` keys, embedded `$alias` values and unknown top-level keys inside a [`StepExpect`](#stepexpect) (for example `caseData`, which belongs under [`ViewExpect`](#viewexpect) `views.$seat`, not `data`). The check is static: untyped JS, `any` and widened keys are not detected; see [Scenario](../learn/05-versions-and-queries.md#scenario).

## Template parameter types

### `CheckGateStep`
```ts
import type { CheckGateStep, CheckInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CheckGateStep, { readonly check: CheckInput; readonly args: Readonly<Record<string, unknown>>; readonly nextState: string; readonly advanceMs?: number | undefined }> = true;
```
One check-gate transition (`check`, `args`, `nextState`, optional `advanceMs`) inside [`CheckGateTemplateParams`](#checkgatetemplateparams)`.checks`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `CheckGateTemplateParams`
```ts
import type { CheckGateStep, CheckGateTemplateParams, ProtocolInput, SpecInput } from "telar/scenario"; import type { NonEmpty } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CheckGateTemplateParams, { readonly id: string; readonly title: string; readonly spec: SpecInput; readonly protocol: ProtocolInput; readonly openData: Readonly<Record<string, unknown>>; readonly startState: string; readonly checks: NonEmpty<CheckGateStep>; readonly clockStart?: string | undefined; readonly stories?: NonEmpty<string> | undefined }> = true;
```
Parameters accepted by [`checkGateHappyPath`](scenario.md#checkgatehappypath); see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `RefusalTemplateParams`
```ts
import type { ProtocolInput, RefusalTemplateParams, SpecInput } from "telar/scenario"; import type { NonEmpty } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RefusalTemplateParams, { readonly id: string; readonly title: string; readonly spec: SpecInput; readonly protocol: ProtocolInput; readonly invalidData: Readonly<Record<string, unknown>>; readonly expectedCode: string; readonly reasonContains?: string | undefined; readonly validData: Readonly<Record<string, unknown>>; readonly startState: string; readonly stories?: NonEmpty<string> | undefined }> = true;
```
Parameters accepted by [`refusalPreservesState`](scenario.md#refusalpreservesstate); see [Scenario](../learn/05-versions-and-queries.md#scenario).

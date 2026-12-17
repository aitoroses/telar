# Scenario values

Value exports from `telar/scenario` for authoring, matching, templatizing, and inspecting executable `telar.scenario/1` [scenarios](../learn/05-versions-and-queries.md#scenario). Companion types live in [Scenario types](scenario-types.md).

## Builder, bindings, and matchers

### `absent`
```ts
import { absent } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof absent, { readonly $absent: true }> = true;
```
Frozen expectation matcher `{ $absent: true }` asserting that a field is absent in `data` or `caseData` assertions; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `bindCase`
```ts
import type { RoleInput } from "telar/scenario"; import { bindCase, type CaseBindingDescriptor, type ProtocolInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof bindCase, <const P extends string, const Par extends string = never>(protocol: ProtocolInput<P>, opts?: { readonly parent?: Par | undefined; readonly forRole?: RoleInput | undefined; readonly scope?: string | undefined; readonly index?: number | undefined }) => CaseBindingDescriptor<Record<Par, string>, P>> = true;
```
Builds a frozen [`CaseBindingDescriptor`](scenario-types.md#casebindingdescriptor) binding a step-created case of `protocol` (optionally filtered by `parent`, `forRole`, `scope`, and `index`) to a `$alias`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `bindMessage`
```ts
import { bindMessage, type MessageBindingDescriptor, type MessageKindInput } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof bindMessage, <const MK extends string, const C extends string = never>(messageKind: MessageKindInput<MK>, opts?: { readonly case?: C | undefined; readonly index?: number | undefined }) => MessageBindingDescriptor<Record<C, string>, MK>> = true;
```
Builds a frozen [`MessageBindingDescriptor`](scenario-types.md#messagebindingdescriptor) binding a step-emitted message of `messageKind` (optionally filtered by `case` and `index`) to a `$alias`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `bindSeatRef`
```ts
import { bindSeatRef, type RoleInput, type SeatBindingDescriptor } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof bindSeatRef, <const R extends string, const C extends string = never>(role: RoleInput<R>, opts?: { readonly case?: C | undefined; readonly scope?: string | undefined; readonly index?: number | undefined }) => SeatBindingDescriptor<Record<C, string>, R>> = true;
```
Builds a frozen [`SeatBindingDescriptor`](scenario-types.md#seatbindingdescriptor) binding an engine-created seat for `role` (optionally filtered by `case`, `scope`, and `index`) to a `$alias`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `casesHashOf`
```ts
import { casesHashOf, type TelarScenarioV1 } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof casesHashOf, (spec: TelarScenarioV1["spec"]) => string> = true;
```
Use `casesHashOf(built.spec)` to compute the expected `specVersion` in a trail proof from the scenario's inline compiled spec. It returns the lowercase SHA-256 hex digest of the canonical JSON after omitting the top-level `rules` and `roster`. Changes to a nested field with either name still affect the hash. A path string throws `TypeError` because this helper reads no files. The engine validates the spec and computes its own [cases version](../learn/05-versions-and-queries.md#version) on admission.
### `contains`
```ts
import { contains } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof contains, (substring: string) => { readonly $contains: string }> = true;
```
Builds a frozen expectation matcher `{ $contains: substring }` asserting substring containment on a string field in `data` or `caseData`; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `scenario`
```ts
import { scenario, type EmptyBindings, type ScenarioBuilder, type ScenarioInit } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; declare const init: ScenarioInit; const r0 = scenario(init); const r1 = scenario({ ...init, config: { sources: { cron: {} } } }); const r2 = scenario({ ...init, config: {} }); const r3 = scenario({ ...init, config: "cfg.json" }); export const check: Eq<[typeof r0, typeof r1, typeof r2, typeof r3], [ScenarioBuilder<EmptyBindings, EmptyBindings, EmptyBindings, string>, ScenarioBuilder<EmptyBindings, EmptyBindings, EmptyBindings, "cron">, ScenarioBuilder<EmptyBindings, EmptyBindings, EmptyBindings, never>, ScenarioBuilder<EmptyBindings, EmptyBindings, EmptyBindings, string>]> = true;
```
Creates an immutable [`ScenarioBuilder`](scenario-types.md#scenariobuilder) from [`ScenarioInit`](scenario-types.md#scenarioinit), tracking declared `$alias` bindings and source instance names at compile time and throwing [`ScenarioCompileError`](#scenariocompileerror) on invalid ids, duplicates, or unresolved aliases; see [Scenario](../learn/05-versions-and-queries.md#scenario).

## Templates

### `checkGateHappyPath`
```ts
import { checkGateHappyPath, type CheckGateTemplateParams, type TelarScenarioV1 } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof checkGateHappyPath, (params: CheckGateTemplateParams) => TelarScenarioV1> = true;
```
Builds a complete [`TelarScenarioV1`](scenario-types.md#telarscenariov1) that opens one case and injects each `ok: true` check event in `params.checks`, asserting each state transition and closure with no awaited checks remaining; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `refusalPreservesState`
```ts
import { refusalPreservesState, type RefusalTemplateParams, type TelarScenarioV1 } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof refusalPreservesState, (params: RefusalTemplateParams) => TelarScenarioV1> = true;
```
Builds a complete [`TelarScenarioV1`](scenario-types.md#telarscenariov1) proving an invalid open refuses with `expectedCode` without recording `case-opened`, while a subsequent valid open succeeds and cancels cleanly; see [Scenario](../learn/05-versions-and-queries.md#scenario).

## Validation and errors

### `ScenarioCompileError`
```ts
import type { NonEmpty } from "telar/spec"; import { ScenarioCompileError, type ScenarioIssue } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<[ConstructorParameters<typeof ScenarioCompileError>, ScenarioCompileError extends Error ? true : never, Pick<ScenarioCompileError, "name" | "path" | "issues">], [[path: string, message: string, issues?: NonEmpty<ScenarioIssue>], true, { readonly name: string; readonly path: string; readonly issues: NonEmpty<ScenarioIssue> }]> = true;
```
Error (`name: "ScenarioCompileError"`) thrown by [`scenario`](#scenario) builder methods and [`stepById`](#stepbyid) carrying `path` and a non-empty `issues` list; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `stepById`
```ts
import { stepById, type ScenarioStepV1 } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof stepById, <S extends Pick<ScenarioStepV1, "note">>(sc: { readonly steps: readonly S[] }, id: string) => S> = true;
```
Finds the step in `sc.steps` whose `[id:<id>]` note tag matches `id`, throwing [`ScenarioCompileError`](#scenariocompileerror) when `id` is malformed or absent; see [Scenario](../learn/05-versions-and-queries.md#scenario).
### `stepIdOf`
```ts
import { stepIdOf, type ScenarioStepV1 } from "telar/scenario"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof stepIdOf, (step: Pick<ScenarioStepV1, "note">) => string | undefined> = true;
```
Extracts the step id from a leading `[id:<id>]` prefix in `step.note`, or returns `undefined` if absent; see [Scenario](../learn/05-versions-and-queries.md#scenario).

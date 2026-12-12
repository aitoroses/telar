# Standard library types

TypeScript types exported by `telar/std` for [verdicts](../learn/06-std-patterns.md#verdict), [readings](../learn/06-std-patterns.md#reading), [judgments](../learn/06-std-patterns.md#judgment), [briefs](../learn/06-std-patterns.md#brief), [Git workspaces](../learn/06-std-patterns.md#git-workspace), comparison [checks](../learn/02-protocols-and-needs.md#check), ISO-UTC [schemas](../learn/02-protocols-and-needs.md#schema), and [actions](../learn/02-protocols-and-needs.md#action). Companion values live in [Standard library values](std.md); observer types live in [Observers](observers.md).

## Accuracy and brief types

### `JudgmentAccuracyRow`
```ts
import type { JudgmentAccuracyRow } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<JudgmentAccuracyRow, { readonly question: string; readonly questionVersion: string; readonly rung: number; readonly labelled: number; readonly correct: number; readonly unlabelled: number; readonly accuracy: number | null }> = true;
```
Decoded row returned by [`judgmentAccuracy`](std.md#judgmentaccuracy) grouped by `question`, `questionVersion`, and `rung`, reporting `labelled` (confident predictions with an override truth), `correct` (labelled predictions matching that truth), and `unlabelled` (confident predictions without one) counts plus `accuracy` (`correct / labelled`, or `null` when `labelled === 0`); see [Judgment](../learn/06-std-patterns.md#judgment).
### `WaivedFindingRow`
```ts
import type { WaivedFindingRow } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<WaivedFindingRow, { readonly case: string; readonly child: string; readonly waiverFact: string; readonly title: string; readonly reason: string; readonly detail: string }> = true;
```
Decoded row returned by [`waivedFindings`](std.md#waivedfindings) listing each waived child finding (`case`, `child`, `waiverFact`, `title`, `detail`) with its waiver `reason`; see [Reading](../learn/06-std-patterns.md#reading).
### `WorkQueueRow`
```ts
import type { WorkQueueRow } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<WorkQueueRow, { readonly slot: string; readonly caseId: string; readonly reason: string; readonly position: number | null; readonly ranked: number; readonly expiresAt: number | null; readonly ageMs: number; readonly capacity: number | null; readonly reserved: number; readonly used: number | null; readonly idleReserved: number | null; }> = true;
```
One visible slot candidate from [workViews](std.md#workviews). `ageMs` measures time in the current state. [Query](../learn/05-versions-and-queries.md#query) reads occupancy, priority and the [reason for waiting](queries.md#the-read-model) from the engine.

### `HostCostRow`
```ts
import type { HostCostRow } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<HostCostRow, { readonly window: string; readonly at: number; readonly passes: number; readonly idlePasses: number; readonly factsReplayed: number; readonly runnerSpawns: number; readonly totalDurationMs: number; readonly avgDurationMs: number; readonly maxDurationMs: number }> = true;
```
Decoded row returned by [`hostCost`](std.md#hostcost) grouped by UTC hour `window` with latest timestamp `at`, `passes`, `idlePasses`, `factsReplayed`, `runnerSpawns`, and pass duration stats (`totalDurationMs`, `avgDurationMs`, `maxDurationMs`); see [Query](../learn/05-versions-and-queries.md#query).
### `StdBrief`
```ts
import type { StdBrief, StdBriefOption, StdBriefRecommendation, StdBriefUrgency, StdTypedRef } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<StdBrief>, { readonly headline: string; readonly context: string; readonly ask: string; readonly options: readonly [StdBriefOption, ...StdBriefOption[]]; readonly recommendation: StdBriefRecommendation; readonly evidence: readonly StdTypedRef[]; readonly urgency: StdBriefUrgency }> = true;
```
Inferred TypeScript value type of [`stdBrief`](std.md#stdbrief) (`Infer<typeof stdBrief>`); see [Brief](../learn/06-std-patterns.md#brief).
### `StdBriefOption`
```ts
import type { Brand } from "telar/spec"; import type { StdBriefOption } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<StdBriefOption>, { readonly id: Brand<string, "OptionId">; readonly label: string; readonly consequence: string }> = true;
```
Inferred TypeScript value type of [`briefOption`](std.md#briefoption) (`Infer<typeof briefOption>`); see [Brief](../learn/06-std-patterns.md#brief).
### `StdBriefRecommendation`
```ts
import type { Brand } from "telar/spec"; import type { StdBriefRecommendation } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<StdBriefRecommendation>, { readonly optionId: Brand<string, "OptionId">; readonly reason: string }> = true;
```
Inferred TypeScript value type of [`briefRecommendation`](std.md#briefrecommendation) (`Infer<typeof briefRecommendation>`); see [Brief](../learn/06-std-patterns.md#brief).
### `StdBriefUrgency`
```ts
import type { StdBriefUrgency } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<StdBriefUrgency, "low" | "normal" | "blocking"> = true;
```
Inferred union type (`"low" | "normal" | "blocking"`) of [`briefUrgency`](std.md#briefurgency); see [Brief](../learn/06-std-patterns.md#brief).
### `StdTypedRef`
```ts
import type { StdTypedRef } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<StdTypedRef>, { readonly kind: string; readonly id: string; readonly title: string }> = true;
```
Inferred TypeScript value type of [`typedRef`](std.md#typedref) (`Infer<typeof typedRef>`); see [Ref](../learn/02-protocols-and-needs.md#ref).

## Comparison, workspace, and timestamp types

### `EqCompareOp`
```ts
import type { EqCompareOp } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<EqCompareOp, "eq" | "ne"> = true;
```
Equality comparison operators (`"eq" | "ne"`) accepted by [`compareBool`](std.md#comparebool) and [`compareString`](std.md#comparestring); see [Check](../learn/02-protocols-and-needs.md#check).
### `OrderCompareOp`
```ts
import type { OrderCompareOp } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<OrderCompareOp, "eq" | "ne" | "lt" | "le" | "gt" | "ge"> = true;
```
Ordered comparison operators (`"eq" | "ne" | "lt" | "le" | "gt" | "ge"`) accepted by [`compareNumber`](std.md#comparenumber); see [Check](../learn/02-protocols-and-needs.md#check).
### `StdCompareChecks`
```ts
import type { Check } from "telar/spec"; import type { compareBoolArgs, compareNumberArgs, compareStringArgs, StdCompareChecks } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<StdCompareChecks<"acme">, { readonly number: Check<"acme.compare-number", typeof compareNumberArgs>; readonly bool: Check<"acme.compare-bool", typeof compareBoolArgs>; readonly string: Check<"acme.compare-string", typeof compareStringArgs> }> = true;
```
Namespaced bundle of `number`, `bool`, and `string` comparison checks returned by [`stdCompareChecks`](std.md#stdcomparechecks) (default `NS = "telar"`); see [Evaluator](../learn/04-world-and-powers.md#evaluator).
### `GitWorkspace`
```ts
import type { GitRepo, GitWorkspace, PreparedWorkspace } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<GitWorkspace, { prepare(input: { readonly seat: string; readonly branch: string; readonly repos: readonly GitRepo[] }): PreparedWorkspace; remove(input: { readonly seat: string; readonly repos: readonly string[]; readonly branch?: string }): void }> = true;
```
Handle returned by [`gitWorkspace`](git-workspace.md#gitworkspace) exposing `prepare` and `remove` for per-seat Git worktrees; see [Git workspace](../learn/06-std-patterns.md#git-workspace).
### `IsoUtcTimestamp`
```ts
import type { Brand } from "telar/spec"; import type { IsoUtcTimestamp } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<IsoUtcTimestamp, Brand<string, "IsoUtcTimestamp">> = true;
```
Branded string type (`Brand<string, "IsoUtcTimestamp">`) produced by [`isoUtcTimestamp`](std.md#isoutctimestamp); see [Schema](../learn/02-protocols-and-needs.md#schema).

## Judgment ladder types

### `ChoiceKindDef`
```ts
import type { AnyTypeDef, NonEmpty } from "telar/spec"; import type { ChoiceKindDef } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ChoiceKindDef<"a" | "b">, { readonly kind: "choice"; readonly options: NonEmpty<"a" | "b">; readonly evidenceRequired: boolean; readonly typedRef?: AnyTypeDef | undefined; readonly annotated: boolean }> = true;
```
Closed-option judgment kind definition returned by [`choiceKind`](std.md#choicekind); see [Judgment](../learn/06-std-patterns.md#judgment).
### `CustomKindDef`
```ts
import type { FieldSchemaMap, NonEmpty } from "telar/spec"; import type { CustomKindDef } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CustomKindDef<"ok" | "no">, { readonly kind: "custom"; readonly fields: FieldSchemaMap; readonly outcomes: NonEmpty<"ok" | "no">; readonly record: readonly string[] }> = true;
```
Custom-field judgment kind definition returned by [`customKind`](std.md#customkind); see [Judgment](../learn/06-std-patterns.md#judgment).
### `JudgmentFragment`
```ts
import type { CheckDecl, ProtocolDecl, SeatLabelsDecl, TypeSchema } from "telar/spec"; import type { JudgmentFragment } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<JudgmentFragment, { readonly checks: Readonly<Record<string, CheckDecl>>; readonly protocols: Readonly<Record<string, ProtocolDecl>>; readonly roles: Readonly<Record<string, { readonly seatLabels: SeatLabelsDecl }>>; readonly schemas: Readonly<Record<string, TypeSchema>> }> = true;
```
Compiled wire fragment (`checks`, `protocols`, `roles`, `schemas`) returned by [`compileJudgmentFragment`](std.md#compilejudgmentfragment); see [Judgment](../learn/06-std-patterns.md#judgment).
### `JudgmentInput`
```ts
import type { AnyTypeDef, Effect, FieldSchemaMap, NonEmpty, TypeDef } from "telar/spec"; import type { JudgmentInput, JudgmentKindDef, JudgmentPolicyDef, JudgmentRung } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<JudgmentInput<"q", "a" | "b">, { readonly question: "q"; readonly questionVersion?: string | undefined; readonly input: AnyTypeDef; readonly extraData?: FieldSchemaMap | undefined; readonly rationale?: TypeDef<string> | undefined; readonly kind: JudgmentKindDef<"a" | "b">; readonly rungs: NonEmpty<JudgmentRung>; readonly policy: JudgmentPolicyDef; readonly outcomeEffects?: Partial<Readonly<Record<"a" | "b", readonly Effect[]>>> | undefined }> = true;
```
Input configuration accepted by [`judgmentProtocol`](std.md#judgmentprotocol) and [`compileJudgmentFragment`](std.md#compilejudgmentfragment); see [Judgment](../learn/06-std-patterns.md#judgment).
### `JudgmentKindDef`
```ts
import type { ChoiceKindDef, CustomKindDef, JudgmentKindDef } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<JudgmentKindDef<"a">, ChoiceKindDef<"a"> | CustomKindDef<"a">> = true;
```
Discriminated union of [`ChoiceKindDef`](#choicekinddef) and [`CustomKindDef`](#customkinddef) accepted in [`JudgmentInput`](#judgmentinput)`.kind`; see [Judgment](../learn/06-std-patterns.md#judgment).
### `JudgmentPolicyDef`
```ts
import type { AnyTypeDef, EvaluatorId, JsonObject, StdEvaluatorId } from "telar/spec"; import type { JudgmentPolicyDef } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<JudgmentPolicyDef, { readonly evaluator: EvaluatorId | StdEvaluatorId; readonly params: JsonObject; readonly paramsSchema: AnyTypeDef }> = true;
```
Policy evaluator id, serialized `params`, and `paramsSchema` governing when a judgment settles or escalates; see [Judgment](../learn/06-std-patterns.md#judgment).
### `JudgmentProtocolBundle`
```ts
import type { AnyCheck, NonEmpty, Protocol } from "telar/spec"; import type { JudgmentProtocolBundle } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<JudgmentProtocolBundle<"q", "a" | "b">, { readonly question: "q"; readonly outcomes: NonEmpty<"a" | "b">; readonly protocol: Protocol<"q", string, "settled-a" | "settled-b">; readonly policyCheck: AnyCheck; readonly rungLabels: Readonly<Record<string, NonEmpty<string>>> }> = true;
```
Frozen bundle (`question`, `outcomes`, `protocol`, `policyCheck`, `rungLabels`) returned by [`judgmentProtocol`](std.md#judgmentprotocol); see [Judgment](../learn/06-std-patterns.md#judgment).
### `JudgmentRung`
```ts
import type { AnyRole } from "telar/spec"; import type { JudgmentRung } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<JudgmentRung, { readonly role: AnyRole; readonly label: string }> = true;
```
One rung in a judgment ladder pairing a role with its `rung` seat label; see [Judgment](../learn/06-std-patterns.md#judgment).
### `LadderPolicy`
```ts
import type { NonEmpty } from "telar/spec"; import type { JudgmentPolicyDef, JudgmentRung, LadderPolicy } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<LadderPolicy, { readonly rungs: NonEmpty<JudgmentRung>; readonly policy: JudgmentPolicyDef }> = true;
```
Frozen `{ rungs, policy }` pair returned by [`ladder`](std.md#ladder) and spread into [`judgmentProtocol`](std.md#judgmentprotocol); see [Judgment](../learn/06-std-patterns.md#judgment).
### `LadderRung`
```ts
import type { AnyRole } from "telar/spec"; import type { LadderRung } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<LadderRung, { readonly role: AnyRole; readonly label: string; readonly threshold: number }> = true;
```
Non-final [`JudgmentRung`](#judgmentrung) carrying a confidence `threshold` in `[0, 1]` passed to [`ladder`](std.md#ladder); see [Judgment](../learn/06-std-patterns.md#judgment).

## Reading and action types

### `BlindReaderSpec`
```ts
import type { AnyContract, AnyRole, FieldRef } from "telar/spec"; import type { BlindReaderSpec } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<BlindReaderSpec<"Ready" | "Reopen">, { readonly role: AnyRole; readonly answerShape: AnyContract; readonly recordFields?: readonly FieldRef[] | undefined; readonly verdictToState: Readonly<Record<"Ready" | "Reopen", string>> }> = true;
```
Per-reader configuration (`role`, `answerShape`, optional `recordFields`, `verdictToState`) passed to [`readingProtocol`](std.md#readingprotocol); see [Reading](../learn/06-std-patterns.md#reading).
### `StdActions`
```ts
import type { Contract, OptionalType, RunnableAction, StructContract, TypeDef } from "telar/spec"; import type { StdActions } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<StdActions, { readonly process: RunnableAction<"telar.std/action/process/1", StructContract<string, { readonly executable: TypeDef<string>; readonly args: OptionalType<TypeDef<readonly string[]>>; readonly cwd: OptionalType<TypeDef<string>> }>, StructContract<string, { readonly exitCode: TypeDef<number>; readonly stdout: TypeDef<string>; readonly stderr: TypeDef<string> }>>; readonly gitFetch: RunnableAction<"telar.std/action/git-fetch/1", StructContract<string, { readonly repoDir: TypeDef<string>; readonly remote: OptionalType<TypeDef<string>>; readonly rev: TypeDef<string> }>, StructContract<string, { readonly fetched: TypeDef<string>; readonly stdout: TypeDef<string> }>>; readonly gitGrepCount: RunnableAction<"telar.std/action/git-grep-count/1", StructContract<string, { readonly repoDir: TypeDef<string>; readonly pattern: TypeDef<string>; readonly paths: OptionalType<TypeDef<readonly string[]>> }>, Contract<string, TypeDef<readonly { readonly file: string; readonly count: number }[]>, readonly { readonly file: string; readonly count: number }[]>> }> = true;
```
Type of [`stdActions`](actions.md#stdactions) exposing the built-in `process`, `gitFetch`, and `gitGrepCount` runnable actions; see [Action](../learn/02-protocols-and-needs.md#action).

### `MachineConfig`
```ts
import type { MachineConfig } from "telar/std";
export const capacity: MachineConfig["capacity"] = { turns: 2 };
```

[Installation](../learn/01-why-telar.md#installation) settings for [shared capacity](std.md#machine). Each account names a provider and a cap in the interval (0, 1]. An optional reserve protects a fraction of the full allowance. The perTurn fraction bounds new commitments. The delegate list grants specific capacity decisions. Each installation lists the accounts it may request. Refresh, freshness and lease intervals use milliseconds. The source receives an account reference. Keep credentials outside configuration.

### `QuotaReader`
```ts
import type { QuotaReader } from "telar/std";
export const sample: QuotaReader = () => ({kind: "unavailable"});
```

Synchronous [installation](../learn/01-why-telar.md#installation) adapter for [shared capacity](std.md#machine). Receives an account id, UTC milliseconds and granted world powers. Returns a [quota reading](#quotareading). Thrown errors become unavailable so private provider responses stay outside the trail.

### `QuotaReading`
```ts
import type { QuotaReading } from "telar/std";
export const observation: QuotaReading = {
  kind: "observed", observedAt: 1000,
  windows: [{id: "period", usedFraction: 0.4, resetsAt: 5000}]
};
```

An [installation](../learn/01-why-telar.md#installation) [quota reader](#quotareader) supplies one or more distinct windows at a known instant or reports unavailable. Each usage fraction ranges from zero through one. Times use UTC milliseconds. A passed reset requires another reading before selection.

# Standard library values

Value exports from `telar/std` for [verdicts](../learn/06-std-patterns.md#verdict), [readings](../learn/06-std-patterns.md#reading), [judgments](../learn/06-std-patterns.md#judgment), [briefs](../learn/06-std-patterns.md#brief), [plans](../learn/06-std-patterns.md#plan), [acknowledgments](../learn/03-roles-seats-and-views.md#acknowledgment), comparison [checks](../learn/02-protocols-and-needs.md#check), and ISO-UTC [schemas](../learn/02-protocols-and-needs.md#schema). Companion types live in [Standard library types](std-types.md); domain-specific std exports live in [Actions](actions.md), [Git workspaces](git-workspace.md), [Observers](observers.md) (including [`instanceCaseObserver`](observers.md#instancecaseobserver)), [Queries](queries.md), [Seat runners](runners.md), and [Sources](sources.md).

## Accuracy query

### `judgmentAccuracy`
```ts
import type { NoViewArgs, View } from "telar/spec"; import { judgmentAccuracy, type JudgmentAccuracyRow } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof judgmentAccuracy, View<JudgmentAccuracyRow, NoViewArgs>> = true;
```
Standard `"judgment-accuracy"` [view](../learn/05-versions-and-queries.md#query) returning [`JudgmentAccuracyRow`](std-types.md#judgmentaccuracyrow) rows from judgment and override facts; see [Judgment](../learn/06-std-patterns.md#judgment).

### `waivedFindings`
```ts
import type { NoViewArgs, View } from "telar/spec"; import { waivedFindings, type WaivedFindingRow } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof waivedFindings, View<WaivedFindingRow, NoViewArgs>> = true;
```
Standard `"waived-findings"` [view](../learn/05-versions-and-queries.md#query) returning [`WaivedFindingRow`](std-types.md#waivedfindingrow) rows listing each waived child finding with its case, finding text, and waiver reason; see [Reading](../learn/06-std-patterns.md#reading).

### `workViews`
```ts
import type { NoViewArgs, View, ViewArg } from "telar/spec"; import { workViews, type WorkQueueRow } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof workViews, readonly [View<WorkQueueRow, NoViewArgs>, View<WorkQueueRow, { readonly caseId: ViewArg<string> }>]> = true;
```
Set `views: workViews` on an installation or spread the pair into existing [views](../learn/05-versions-and-queries.md#query). `telar query queue` lists visible slot holders, ready waiters in admission order and blocked work. `telar query explain-work c-000002` selects one case. Both return [WorkQueueRow](std-types.md#workqueuerow) rows from the [read model](queries.md#the-read-model).

### `hostCost`
```ts
import type { NoViewArgs, View } from "telar/spec"; import { hostCost, type HostCostRow } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof hostCost, View<HostCostRow, NoViewArgs>> = true;
```
Standard `"host-cost"` [view](../learn/05-versions-and-queries.md#query) returning [`HostCostRow`](std-types.md#hostcostrow) rows summarizing [host pass telemetry](host.md#host-pass-telemetry) by UTC hour; see [Query](../learn/05-versions-and-queries.md#query).

## Acknowledgments and missed-ack

### `HOUR_MS`
```ts
import { HOUR_MS } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof HOUR_MS, 3600000> = true;
```
Constant `3_600_000` (milliseconds in one hour) for [`ack`](spec-core.md#ack) deadlines; see [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).
### `defaultMissPolicy`
```ts
import type { AnyRole, MissActionDef, ProtocolTarget } from "telar/spec"; import { defaultMissPolicy } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defaultMissPolicy, (missedAckTarget: ProtocolTarget, responsible: AnyRole) => readonly [MissActionDef, MissActionDef]> = true;
```
Returns the frozen two-step `onMiss` policy `[redeliver(), openOnMiss(missedAckTarget, { for: responsible, data: { message: msg.id, messageKind: msg.kind, toRole: msg.toRole } })]`; see [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).
### `missedAckAnswer`
```ts
import type { Contract, TaggedStructType, TypeDef } from "telar/spec"; import { missedAckAnswer } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof missedAckAnswer, Contract<"missed-ack-answer", TaggedStructType<"Handled", { readonly note: TypeDef<string> }>, { readonly _tag: "Handled"; readonly note: string }, "Handled">> = true;
```
Default `"missed-ack-answer"` contract (`{ _tag: "Handled", note }`) used by [`missedAckProtocol`](#missedackprotocol); see [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).
### `missedAckProtocol`
```ts
import type { AnyContract, AnyRole, NonEmpty, Protocol } from "telar/spec"; import { missedAckProtocol } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof missedAckProtocol, (def: { readonly name?: string | undefined; readonly responsible: AnyRole | NonEmpty<AnyRole>; readonly answerShape?: AnyContract | undefined }) => Protocol<string, "open" | "handling" | "closed", "closed">> = true;
```
Builds a three-state (`open` -> `handling` -> `closed`) missed-acknowledgment protocol (default name `"missed-ack"`, default shape [`missedAckAnswer`](#missedackanswer)) that records `note`; see [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

## Briefs, text, and typed refs

### `BRIEF_VALIDATOR_ID`
```ts
import { BRIEF_VALIDATOR_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof BRIEF_VALIDATOR_ID, "telar.std/brief/2"> = true;
```
Validator id `"telar.std/brief/2"` attached to [`stdBrief`](#stdbrief) to keep raw identifiers out of prose fields and validate option recommendations; see [Brief](../learn/06-std-patterns.md#brief).
### `ENGINEERING_TEXT_MAX`
```ts
import { ENGINEERING_TEXT_MAX } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof ENGINEERING_TEXT_MAX, 2000> = true;
```
Default `maxLength` (`2000`) used by [`engineeringText`](#engineeringtext); see [Brief](../learn/06-std-patterns.md#brief).
### `PROSE_VALIDATOR_ID`
```ts
import { PROSE_VALIDATOR_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof PROSE_VALIDATOR_ID, "telar.std/prose/1"> = true;
```
Validator id `"telar.std/prose/1"` attached to [`personText`](#persontext) to reject raw internal identifiers in person-facing text; see [Brief](../learn/06-std-patterns.md#brief).
### `briefOption`
```ts
import type { StructContract, TypeDef } from "telar/spec"; import { briefOption, optionId } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof briefOption, StructContract<"brief-option", { readonly id: typeof optionId; readonly label: TypeDef<string>; readonly consequence: TypeDef<string> }>> = true;
```
`"brief-option"` struct contract with agent [`optionId`](#optionid) and person-facing `label` (max 40) and `consequence` (max 200); see [Brief](../learn/06-std-patterns.md#brief) and [`StdBriefOption`](std-types.md#stdbriefoption).
### `briefRecommendation`
```ts
import type { StructContract, TypeDef } from "telar/spec"; import { briefRecommendation, optionId } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof briefRecommendation, StructContract<"brief-recommendation", { readonly optionId: typeof optionId; readonly reason: TypeDef<string> }>> = true;
```
`"brief-recommendation"` struct contract naming the recommended [`optionId`](#optionid) and person-facing `reason` (max 200); see [Brief](../learn/06-std-patterns.md#brief) and [`StdBriefRecommendation`](std-types.md#stdbriefrecommendation).
### `briefUrgency`
```ts
import type { TypeDef } from "telar/spec"; import { briefUrgency } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof briefUrgency, TypeDef<"low" | "normal" | "blocking">> = true;
```
Person-facing enum schema (`"low" | "normal" | "blocking"`) for brief urgency; see [Brief](../learn/06-std-patterns.md#brief) and [`StdBriefUrgency`](std-types.md#stdbriefurgency).
### `engineeringText`
```ts
import type { TypeDef } from "telar/spec"; import { engineeringText } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof engineeringText, (maxLength?: number, description?: string) => TypeDef<string>> = true;
```
Builds a non-empty, agent-audience string schema bounded by `maxLength` (default [`ENGINEERING_TEXT_MAX`](#engineering_text_max)); see [Brief](../learn/06-std-patterns.md#brief).
### `optionId`
```ts
import type { Brand, TypeDef } from "telar/spec"; import { optionId } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof optionId, TypeDef<Brand<string, "OptionId">>> = true;
```
Non-empty, agent-audience string schema branded `"OptionId"` for stable option identifiers in [`briefOption`](#briefoption) and [`briefRecommendation`](#briefrecommendation); see [Brief](../learn/06-std-patterns.md#brief).
### `personText`
```ts
import type { Brand, TypeDef } from "telar/spec"; import { personText } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof personText, TypeDef<Brand<string, "PersonText">>> = true;
```
Non-empty, person-audience string schema branded `"PersonText"` and validated by [`PROSE_VALIDATOR_ID`](#prose_validator_id); see [Brief](../learn/06-std-patterns.md#brief).
### `stdBrief`
```ts
import type { StructContract, TypeDef } from "telar/spec"; import { briefRecommendation, briefUrgency, stdBrief, type StdBriefOption, type StdTypedRef } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof stdBrief, StructContract<"std-brief", { readonly headline: TypeDef<string>; readonly context: TypeDef<string>; readonly ask: TypeDef<string>; readonly options: TypeDef<readonly [StdBriefOption, ...StdBriefOption[]]>; readonly recommendation: typeof briefRecommendation; readonly evidence: TypeDef<readonly StdTypedRef[]>; readonly urgency: typeof briefUrgency }>> = true;
```
Standard `"std-brief"` contract validated by [`BRIEF_VALIDATOR_ID`](#brief_validator_id) with prose fields, non-empty `options`, `recommendation`, `evidence`, and `urgency`; see [Brief](../learn/06-std-patterns.md#brief) and [`StdBrief`](std-types.md#stdbrief).
### `typedRef`
```ts
import type { StructContract, TypeDef } from "telar/spec"; import { typedRef } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof typedRef, StructContract<"typed-ref", { readonly kind: TypeDef<string>; readonly id: TypeDef<string>; readonly title: TypeDef<string> }>> = true;
```
`"typed-ref"` struct contract carrying agent `kind` and `id` alongside a person-facing `title` for structured references; see [Ref](../learn/02-protocols-and-needs.md#ref) and [`StdTypedRef`](std-types.md#stdtypedref).

## Comparison checks

### `COMPARE_EVALUATOR_ID`
```ts
import { COMPARE_EVALUATOR_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof COMPARE_EVALUATOR_ID, "telar.std/compare/1"> = true;
```
Built-in evaluator id `"telar.std/compare/1"` backing the standard comparison checks; see [Evaluator](../learn/04-world-and-powers.md#evaluator).
### `compareBool`
```ts
import type { Check } from "telar/spec"; import { compareBool, compareBoolArgs } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof compareBool, Check<"telar.compare-bool", typeof compareBoolArgs>> = true;
```
Prebuilt `"telar.compare-bool"` check comparing two booleans (`eq` or `ne`) under [`COMPARE_EVALUATOR_ID`](#compare_evaluator_id); see [Check](../learn/02-protocols-and-needs.md#check).
### `compareBoolArgs`
```ts
import type { StructContract, TypeDef } from "telar/spec"; import { compareBoolArgs, type EqCompareOp } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof compareBoolArgs, StructContract<"compare-bool-args", { readonly left: TypeDef<boolean>; readonly op: TypeDef<EqCompareOp>; readonly right: TypeDef<boolean> }>> = true;
```
`"compare-bool-args"` input contract (`{ left, op, right }`) for [`compareBool`](#comparebool); see [Check](../learn/02-protocols-and-needs.md#check).
### `compareNumber`
```ts
import type { Check } from "telar/spec"; import { compareNumber, compareNumberArgs } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof compareNumber, Check<"telar.compare-number", typeof compareNumberArgs>> = true;
```
Prebuilt `"telar.compare-number"` check comparing two non-negative integers (`eq`, `ne`, `lt`, `le`, `gt`, `ge`) under [`COMPARE_EVALUATOR_ID`](#compare_evaluator_id); see [Check](../learn/02-protocols-and-needs.md#check).
### `compareNumberArgs`
```ts
import type { StructContract, TypeDef } from "telar/spec"; import { compareNumberArgs, type OrderCompareOp } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof compareNumberArgs, StructContract<"compare-number-args", { readonly left: TypeDef<number>; readonly op: TypeDef<OrderCompareOp>; readonly right: TypeDef<number> }>> = true;
```
`"compare-number-args"` input contract (`{ left, op, right }`) for [`compareNumber`](#comparenumber); see [Check](../learn/02-protocols-and-needs.md#check).
### `compareString`
```ts
import type { Check } from "telar/spec"; import { compareString, compareStringArgs } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof compareString, Check<"telar.compare-string", typeof compareStringArgs>> = true;
```
Prebuilt `"telar.compare-string"` check comparing two non-empty strings (`eq` or `ne`) under [`COMPARE_EVALUATOR_ID`](#compare_evaluator_id); see [Check](../learn/02-protocols-and-needs.md#check).
### `compareStringArgs`
```ts
import type { StructContract, TypeDef } from "telar/spec"; import { compareStringArgs, type EqCompareOp } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof compareStringArgs, StructContract<"compare-string-args", { readonly left: TypeDef<string>; readonly op: TypeDef<EqCompareOp>; readonly right: TypeDef<string> }>> = true;
```
`"compare-string-args"` input contract (`{ left, op, right }`) for [`compareString`](#comparestring); see [Check](../learn/02-protocols-and-needs.md#check).
### `stdCompareChecks`
```ts
import { stdCompareChecks, type StdCompareChecks } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof stdCompareChecks, { (): StdCompareChecks; <const NS extends string>(namespace: NS): StdCompareChecks<NS> }> = true;
```
Constructs a frozen `{ number, bool, string }` set of comparison checks prefixed with `namespace` (default `"telar"`); see [Evaluator](../learn/04-world-and-powers.md#evaluator) and [`StdCompareChecks`](std-types.md#stdcomparechecks).

## ISO-UTC timestamps

### `ISO_UTC_VALIDATOR_ID`
```ts
import { ISO_UTC_VALIDATOR_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof ISO_UTC_VALIDATOR_ID, "telar.std/iso-utc/1"> = true;
```
Validator id `"telar.std/iso-utc/1"` enforcing strict UTC ISO-8601 timestamps ending in `Z`; see [Schema](../learn/02-protocols-and-needs.md#schema).
### `isoUtcTimestamp`
```ts
import type { AnnotationsInput, TypeDef } from "telar/spec"; import { isoUtcTimestamp, type IsoUtcTimestamp } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof isoUtcTimestamp, (opts?: AnnotationsInput) => TypeDef<IsoUtcTimestamp>> = true;
```
Builds a non-empty string schema branded `"IsoUtcTimestamp"` and validated by [`ISO_UTC_VALIDATOR_ID`](#iso_utc_validator_id) with optional metadata overrides; see [Schema](../learn/02-protocols-and-needs.md#schema) and [`IsoUtcTimestamp`](std-types.md#isoutctimestamp).

## Judgment ladders

### `LADDER_EVALUATOR_ID`
```ts
import { LADDER_EVALUATOR_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof LADDER_EVALUATOR_ID, "telar.std/ladder/1"> = true;
```
Built-in evaluator id `"telar.std/ladder/1"` evaluating confidence thresholds for [`ladder`](#ladder) policies; see [Judgment](../learn/06-std-patterns.md#judgment).
### `choiceKind`
```ts
import type { AnyTypeDef, NonEmpty } from "telar/spec"; import { choiceKind, type ChoiceKindDef } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof choiceKind, <const O extends string>(opts: { readonly options: NonEmpty<O>; readonly evidenceRequired?: boolean | undefined; readonly typedRef?: AnyTypeDef | undefined; readonly annotated?: boolean | undefined }) => ChoiceKindDef<O>> = true;
```
Declares a closed-option judgment kind (`option`, `probability`, and optional or required `evidence` refs); see [Judgment](../learn/06-std-patterns.md#judgment) and [`ChoiceKindDef`](std-types.md#choicekinddef).
### `compileJudgmentFragment`
```ts
import { compileJudgmentFragment, type JudgmentFragment, type JudgmentInput } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof compileJudgmentFragment, <const Q extends string, const O extends string>(def: JudgmentInput<Q, O>) => JudgmentFragment> = true;
```
Builds and compiles a standalone judgment into a wire [`JudgmentFragment`](std-types.md#judgmentfragment) (`checks`, `protocols`, `roles`, `schemas`), throwing [`SpecCompileError`](spec-core.md#speccompileerror) on invalid definitions; see [Judgment](../learn/06-std-patterns.md#judgment).
### `customKind`
```ts
import type { FieldSchemaMap, NonEmpty } from "telar/spec"; import { customKind, type CustomKindDef } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof customKind, <const O extends string>(opts: { readonly fields: FieldSchemaMap; readonly outcomes: NonEmpty<O>; readonly record: readonly string[] }) => CustomKindDef<O>> = true;
```
Declares a custom-field judgment kind with explicit `fields`, `outcomes`, and required `record` field names copied into each answer record; see [Judgment](../learn/06-std-patterns.md#judgment) and [`CustomKindDef`](std-types.md#customkinddef).
### `judgmentOverrideProtocol`
```ts
import type { Check, NonEmpty, Protocol, TypeDef } from "telar/spec"; import { compareNumberArgs, judgmentOverrideProtocol, type JudgmentRung } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof judgmentOverrideProtocol, <const Q extends string, const O extends string>(def: { readonly question: Q; readonly outcomes: NonEmpty<O>; readonly rungs: NonEmpty<JudgmentRung>; readonly rationale?: TypeDef<string> | undefined; readonly compareNumberCheck?: Check<string, typeof compareNumberArgs> | undefined }) => Protocol<`${Q}-override`, string, "overridden"> | undefined> = true;
```
Builds a predecessor-linked `<question>-override` protocol allowing higher rungs to override a settled judgment, or returns `undefined` when fewer than two rungs exist; see [Judgment](../learn/06-std-patterns.md#judgment).
### `judgmentProtocol`
```ts
import { judgmentProtocol, type JudgmentInput, type JudgmentProtocolBundle } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof judgmentProtocol, <const Q extends string, const O extends string>(def: JudgmentInput<Q, O>) => JudgmentProtocolBundle<Q, O>> = true;
```
Builds a multi-rung judgment protocol (`asking-k` -> `deciding-k` -> `settled-<outcome>`), policy check, and collected rung labels, throwing [`SpecCompileError`](spec-core.md#speccompileerror) on invalid ids, duplicates, or reserved field names; see [Judgment](../learn/06-std-patterns.md#judgment).
### `ladder`
```ts
import { ladder, type JudgmentRung, type LadderPolicy, type LadderRung } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof ladder, (rungs: readonly LadderRung[], last: JudgmentRung) => LadderPolicy> = true;
```
Composes thresholded intermediate rungs plus a final rung into a [`LadderPolicy`](std-types.md#ladderpolicy) evaluated by [`LADDER_EVALUATOR_ID`](#ladder_evaluator_id), throwing [`SpecCompileError`](spec-core.md#speccompileerror) on out-of-range thresholds or duplicate `role/label` rungs; see [Judgment](../learn/06-std-patterns.md#judgment).
### `withRungLabels`
```ts
import type { NonEmpty, Role } from "telar/spec"; import { withRungLabels } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof withRungLabels, <const Name extends string>(base: Role<Name>, labels: NonEmpty<string>) => Role<Name, { readonly rung: NonEmpty<string> }>> = true;
```
Returns a new role preserving `base.name`, `view`, and `includePredecessor` with `labels` merged and sorted into `seatLabels.rung`; see [Judgment](../learn/06-std-patterns.md#judgment).

## Plans, readings, and verdicts

### `planProtocol`
```ts
import type { AnyContract, AnyRole, NonEmpty, Protocol, ProtocolTarget } from "telar/spec"; import { planProtocol } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof planProtocol, <const Name extends string>(def: { readonly name: Name; readonly planner: AnyRole | NonEmpty<AnyRole>; readonly itemProtocol: ProtocolTarget; readonly approveShape?: AnyContract | undefined }) => Protocol<Name, "planning" | "running" | "done", "done">> = true;
```
Builds a parent plan protocol (`planning` -> `running` -> `done`) approved by `planner` that finishes only once at least one child `itemProtocol` case has opened and all have ended; see [Plan](../learn/06-std-patterns.md#plan).
### `readingProtocol`
```ts
import type { Check, FieldRef, NonEmpty, Protocol, ProtocolDataInput } from "telar/spec"; import { compareStringArgs, readingProtocol, type BlindReaderSpec } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof readingProtocol, <const Name extends string, const F extends string>(def: { readonly name: Name; readonly data: ProtocolDataInput; readonly finalStates: NonEmpty<F>; readonly readerField?: FieldRef<string, string> | undefined; readonly readers: NonEmpty<BlindReaderSpec>; readonly compareStringCheck?: Check<string, typeof compareStringArgs> | undefined }) => Protocol<Name, string, F>> = true;
```
Builds a blind-view reading protocol routing one or more [`BlindReaderSpec`](std-types.md#blindreaderspec) readers (requiring `readerField` when multiple readers are configured) from their verdicts to `finalStates`; see [Reading](../learn/06-std-patterns.md#reading).
### `verdictContract`
```ts
import type { Contract, FieldSchemaMap, NonEmpty, UnionType } from "telar/spec"; import { verdictContract } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof verdictContract, <const Name extends string, const V extends string>(name: Name, verdicts: NonEmpty<V>, fieldsPerVerdict?: FieldSchemaMap) => Contract<Name, UnionType<Readonly<Record<V, FieldSchemaMap>>>, unknown, V>> = true;
```
Builds a tagged union contract with one variant per verdict in `verdicts`, each sharing `fieldsPerVerdict` (default `{}`); see [Verdict](../learn/06-std-patterns.md#verdict).

## Shared capacity

### `machine`
```ts
import { machine, type MachineConfig } from "telar/std";
const settings = {
  name: "machine",
  capacity: {turns: 2},
  accounts: {"account-a": {provider: "sample", cap: 0.8}},
  installations: {team: {accounts: ["account-a"]}},
  policy: {
    spend: [["account-a"]],
    quota: {refreshMs: 30000, staleAfterMs: 120000},
    leases: {heartbeatMs: 10000, expiresAfterMs: 60000}
  }
} satisfies MachineConfig;
export const config = machine.config(settings);
```

A standard [installation](../learn/01-why-telar.md#installation) for observing shared account capacity. Register provider adapters in the installation entry with `machine.withReaders` and export its `declare` and `call`. The host polls one source per enabled account. Missing readers report unavailable. The owner can run `telar query accounts` to see the latest observations.

`machine.explain` takes the [configuration](std-types.md#machineconfig), the requesting installation, ordered groups of compatible accounts, current UTC milliseconds and observed account state. It filters access before returning reasons. Among eligible accounts in a group it prefers earlier spending tiers, then sooner resets, then input order. Its result is advisory. It grants no lease and starts no process.

Each grant reserves the account's `perTurn` fraction in every window. The default is 0.05. An active lease counts against the turn limit even after its heartbeat deadline. A confirmed return frees the turn. Its quota reservation remains until a newer observation covers the return. A provider cooldown still applies after that observation.

The installation opens a standing `capacity` case. The owner can answer `pause`, `reserve`, `limit` or `setSpendingOrder`. List a subset in `delegate` to let a manual delegate answer those kinds. A reserve can only increase protection and a limit can only lower the configured turn count. Reducing the limit lets running turns finish.

For example, to pause an account for five minutes, submit this answer on the capacity case using the authorized seat.

```json
{"kind":"pause","account":"account-a","reason":"Drain running work","expires":{"kind":"duration","ms":300000}}
```

A deadline uses `{kind:"deadline", at}` in UTC milliseconds. For a reset use `{kind:"reset", account, window}`. The last observation before the answer fixes the deadline. Missing or stale windows make the decision ineffective. Later observations cannot extend it. A repeated account in a spending order keeps its first position. Expired decisions drop out on the next request. The allocator recomputes policy from current configuration and remaining decisions.

Use `telar query overrides --json` for decision history and `telar query leases --json` for the grant and latest renewal or return. The shared installation's owner sees the full trail. The delegate sees the capacity case through its seat. Register any reader capabilities as the second argument to `machine.withReaders` and grant only the powers the adapter needs.

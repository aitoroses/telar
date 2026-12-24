# Spec wire types

Compiled `telar.spec/1` wire declarations and runtime surface types exported by `telar/spec` for [installations](../learn/01-why-telar.md#installation), [powers and grants](../learn/04-world-and-powers.md#powers-and-grants), [views](../learn/03-roles-seats-and-views.md#view), [send hooks](../learn/03-roles-seats-and-views.md#send-hook), and Standard Schema v1 validation. Authoring AST types live in [Spec types](spec-types.md), and value constructors live in [Spec core](spec-core.md) and [Spec schema and values](spec-schema.md).

## Wire spec envelope, primitives, and schemas

### `TelarSpecV1`

```ts
import type { ActionDecl, CheckDecl, ClassDecl, HooksDecl, JsonObject, MessageDecl, ProtocolDecl, RoleDecl, RosterDecl, TelarSpecV1, TypeSchema } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<TelarSpecV1, { readonly format: "telar.spec/1"; readonly profile?: "m1"; readonly name: string; readonly schemas: Readonly<Record<string, TypeSchema>>; readonly classes: Readonly<Record<string, ClassDecl>>; readonly roles: Readonly<Record<string, RoleDecl>>; readonly checks: Readonly<Record<string, CheckDecl>>; readonly actions: Readonly<Record<string, ActionDecl>>; readonly messages: Readonly<Record<string, MessageDecl>>; readonly root: string; readonly protocols: Readonly<Record<string, ProtocolDecl>>; readonly roster: RosterDecl; readonly hooks?: HooksDecl; readonly rules?: JsonObject }> = true;
```

Root compiled `telar.spec/1` wire document emitted by [`compile`](spec-core.md#compile), carrying schemas, classes, roles, checks, actions, messages, root protocol id, protocols, roster, and optional hooks and rules. See [Installation](../learn/01-why-telar.md#installation).

### `HooksDecl`

```ts
import type { HooksDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<HooksDecl, { readonly send?: string }> = true;
```

Wire hook bindings inside [`TelarSpecV1`](#telarspecv1)`.hooks`, naming the optional `send` hook id lowered from [`installation`](spec-core.md#installation). See [Send hook](../learn/03-roles-seats-and-views.md#send-hook).

### `JsonPrimitive`

```ts
import type { JsonPrimitive } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<JsonPrimitive, string | number | boolean | null> = true;
```

Scalar JSON leaf type (`string | number | boolean | null`) accepted inside [`JsonValue`](#jsonvalue) and wire literals. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `JsonValue`

```ts
import type { JsonObject, JsonPrimitive, JsonValue } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<JsonValue, JsonPrimitive | readonly JsonValue[] | JsonObject> = true;
```

Recursive JSON value type used for wire defaults, schema `examples`, observer `params`, and [`ArgValue`](#argvalue) literals. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `JsonObject`

```ts
import type { JsonObject, JsonValue } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<JsonObject, { readonly [key: string]: JsonValue }> = true;
```

Readonly string-keyed map of [`JsonValue`](#jsonvalue) entries, used for [`CheckObserveDecl`](#checkobservedecl)`.params` and [`TelarSpecV1`](#telarspecv1)`.rules`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `NonEmpty`

```ts
import type { NonEmpty } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<NonEmpty<string>, readonly [string, ...string[]]> = true;
```

Readonly tuple requiring at least one element of `T`, used across wire declarations that reject empty lists. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `Audience`

```ts
import type { Audience } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<Audience, "person" | "agent"> = true;
```

Target reader marker (`"person" | "agent"`) stored in [`SchemaAnnotations`](#schemaannotations) for schema fields and contracts from [`t`](spec-schema.md#t). See [Contract](../learn/02-protocols-and-needs.md#contract).

### `ViewKind`

```ts
import type { ViewKind } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ViewKind, "lineage" | "blind" | "all"> = true;
```

Visibility mode (`"lineage" | "blind" | "all"`) declared on [`ViewPolicyDecl`](#viewpolicydecl) and [`RoleDecl`](#roledecl) via [`role`](spec-core.md#role) or [`roleView`](spec-core.md#roleview). See [View](../learn/03-roles-seats-and-views.md#view).

### `EffortLevel`

```ts
import type { EffortLevel } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<EffortLevel, "low" | "medium" | "high"> = true;
```

Model reasoning effort level (`"low" | "medium" | "high"`) stored on [`FallbackSeatBindingDecl`](#fallbackseatbindingdecl) and [`SeatBindingDecl`](#seatbindingdecl). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RecordMode`

```ts
import type { RecordMode } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<RecordMode, "set" | "append"> = true;
```

Case-data write mode (`"set" | "append"`) on `record-data` variants of [`EffectDecl`](#effectdecl), lowered from [`set`](spec-core.md#set) and [`append`](spec-core.md#append). See [Effect](../learn/02-protocols-and-needs.md#effect).

### `BriefPiece`

```ts
import type { BriefPiece } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<BriefPiece, "you" | "owes" | "guide" | "asked" | "parentOrder" | "file" | "summary"> = true;
```

Named section included in a seat's brief on [`RoleDecl`](#roledecl) or [`ProtocolDecl`](#protocoldecl), configured via [`role`](spec-core.md#role), [`roleBrief`](spec-core.md#rolebrief), or [`protocol`](spec-core.md#protocol). See [Brief](../learn/06-std-patterns.md#brief).

### `SchemaAnnotations`

```ts
import type { Audience, JsonValue, SchemaAnnotations } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SchemaAnnotations, { readonly description?: string; readonly examples?: readonly JsonValue[]; readonly audience?: Audience; readonly guide?: string }> = true;
```

Optional documentation metadata (`description`, `examples`, `audience`, `guide`) attached to every variant of [`TypeSchema`](#typeschema) from [`t`](spec-schema.md#t). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StructFieldDecl`

```ts
import type { StructFieldDecl, TypeSchema } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<StructFieldDecl, { readonly schema: TypeSchema; readonly optional?: true }> = true;
```

One field descriptor inside a `"struct"` [`TypeSchema`](#typeschema), pairing its compiled `schema` with `optional?: true`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `TypeSchema`

```ts
import type { NonEmpty, SchemaAnnotations, StructFieldDecl, TypeSchema } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<
  TypeSchema,
  | (SchemaAnnotations & { readonly kind: "string"; readonly brand?: string; readonly nonEmpty?: boolean; readonly maxLength?: number; readonly validator?: string })
  | (SchemaAnnotations & { readonly kind: "number"; readonly brand?: string; readonly integer?: boolean; readonly min?: number; readonly max?: number; readonly exclusiveMin?: number; readonly exclusiveMax?: number })
  | (SchemaAnnotations & { readonly kind: "boolean"; readonly brand?: string })
  | (SchemaAnnotations & { readonly kind: "literal"; readonly value: string | number | boolean })
  | (SchemaAnnotations & { readonly kind: "enum"; readonly values: NonEmpty<string> })
  | (SchemaAnnotations & { readonly kind: "array"; readonly item: TypeSchema; readonly nonEmpty?: boolean })
  | (SchemaAnnotations & { readonly kind: "struct"; readonly fields: Readonly<Record<string, StructFieldDecl>>; readonly validator?: string })
  | (SchemaAnnotations & { readonly kind: "union"; readonly tag: string; readonly variants: Readonly<Record<string, TypeSchema>> })
  | (SchemaAnnotations & { readonly kind: "ref"; readonly schema: string })
> = true;
```

Discriminated union of all nine compiled wire schema kinds (`"string"`, `"number"`, `"boolean"`, `"literal"`, `"enum"`, `"array"`, `"struct"`, `"union"`, `"ref"`), each carrying [`SchemaAnnotations`](#schemaannotations) and lowered from [`t`](spec-schema.md#t) and [`contract`](spec-schema.md#contract). See [Schema](../learn/02-protocols-and-needs.md#schema).

## Roles, classes, checks, actions, and messages

### `DelegationDecl`

```ts
import type { DelegationDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<DelegationDecl, { readonly role: string; readonly forRole: string }> = true;
```

Away-delegation entry `{ role, forRole }` inside [`ClassDecl`](#classdecl)`.delegatedWhenAway`, lowered from [`defineClass`](spec-core.md#defineclass). See [Class](../learn/02-protocols-and-needs.md#class).

### `EvidenceDelegationDecl`

```ts
import type { EvidenceDelegationDecl, NonEmpty } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<EvidenceDelegationDecl, { readonly role: string; readonly forRole: string; readonly field: string; readonly kinds: NonEmpty<string> }> = true;
```

Evidence-gated delegation entry `{ role, forRole, field, kinds }` inside [`ClassDecl`](#classdecl)`.delegatedWithEvidence`, lowered from [`defineClass`](spec-core.md#defineclass). See [`EvidenceDelegationInput`](spec-types.md#evidencedelegationinput) for path syntax, precedence, and scope, and [Class](../learn/02-protocols-and-needs.md#class).

### `ClassDecl`

```ts
import type { ClassDecl, DelegationDecl, EvidenceDelegationDecl, NonEmpty } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ClassDecl, { readonly authorizedRoles: NonEmpty<string>; readonly delegatedWhenAway?: readonly DelegationDecl[]; readonly delegatedWithEvidence?: readonly EvidenceDelegationDecl[]; readonly requires: readonly string[]; readonly admitsImpossible: boolean; readonly guide?: string }> = true;
```

Compiled authorization class in [`TelarSpecV1`](#telarspecv1)`.classes`, lowered from [`defineClass`](spec-core.md#defineclass) with `authorizedRoles`, optional `delegatedWhenAway`, optional `delegatedWithEvidence`, `requires`, `admitsImpossible`, and optional `guide`. See [Class](../learn/02-protocols-and-needs.md#class).

### `ViewPolicyDecl`

```ts
import type { ViewKind, ViewPolicyDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ViewPolicyDecl, { readonly view: ViewKind; readonly includePredecessor?: boolean }> = true;
```

Wire view policy `{ view, includePredecessor? }` shared by [`RoleDecl`](#roledecl) and [`ProtocolDecl`](#protocoldecl)`.roleViews`, lowered from [`role`](spec-core.md#role) and [`roleView`](spec-core.md#roleview). See [View](../learn/03-roles-seats-and-views.md#view).

### `SeatLabelsDecl`

```ts
import type { NonEmpty, SeatLabelsDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SeatLabelsDecl, Readonly<Record<string, NonEmpty<string>>>> = true;
```

Map of seat label keys to allowed [`NonEmpty`](#nonempty)`<string>` value sets on [`RoleDecl`](#roledecl)`.seatLabels`, lowered from [`role`](spec-core.md#role). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `SectionArgDecl`

```ts
import type { SectionArgDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SectionArgDecl, "$case" | "$parent" | { readonly $field: string }> = true;
```

Compiled argument binding on [`DisplaySectionDecl`](#displaysectiondecl)`.args` in `telar.spec/1`. See [Protocol](../learn/01-why-telar.md#protocol).

### `DisplaySectionDecl`

```ts
import type { DisplaySectionDecl, SectionArgDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<DisplaySectionDecl, { readonly view: string; readonly args?: Readonly<Record<string, SectionArgDecl>>; readonly show?: readonly string[]; readonly limit?: number }> = true;
```

Compiled embedded view section on [`DisplayDecl`](#displaydecl)`.sections` or [`RoleProtocolBriefDecl`](#roleprotocolbriefdecl)`.sections`. See [View](../learn/03-roles-seats-and-views.md#view).

### `DisplayDecl`

```ts
import type { DisplayDecl, DisplaySectionDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<DisplayDecl, { readonly title?: string; readonly prompt?: string; readonly link?: string; readonly fields?: readonly string[]; readonly sections?: readonly DisplaySectionDecl[] }> = true;
```

Compiled protocol display configuration on [`ProtocolDecl`](#protocoldecl)`.display`, lowered from [`protocol`](spec-core.md#protocol). See [Protocol](../learn/01-why-telar.md#protocol).

### `RoleProtocolBriefDecl`

```ts
import type { DisplaySectionDecl, RoleProtocolBriefDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<RoleProtocolBriefDecl, { readonly childReply?: { readonly protocol: string; readonly state: string; readonly parentField: string; readonly childField: string; readonly recipientField: string; readonly field: string }; readonly fields?: readonly string[]; readonly sections?: readonly DisplaySectionDecl[] }> = true;
```

Compiled per-protocol brief declaration inside [`RoleBriefMapDecl`](#rolebriefmapdecl). See [Role](../learn/02-protocols-and-needs.md#role).

### `RoleBriefMapDecl`

```ts
import type { RoleBriefMapDecl, RoleProtocolBriefDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<RoleBriefMapDecl, Readonly<Record<string, RoleProtocolBriefDecl>>> = true;
```

Compiled map from protocol name to [`RoleProtocolBriefDecl`](#roleprotocolbriefdecl) on [`RoleDecl`](#roledecl)`.brief`. See [Role](../learn/02-protocols-and-needs.md#role).

### `RoleDecl`

```ts
import type { BriefPiece, RoleBriefMapDecl, RoleDecl, SeatLabelsDecl, ViewKind } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<RoleDecl, { readonly view: ViewKind; readonly includePredecessor?: boolean; readonly seatLabels?: SeatLabelsDecl; readonly guide?: string; readonly brief?: readonly BriefPiece[] | RoleBriefMapDecl }> = true;
```

Compiled role entry in [`TelarSpecV1`](#telarspecv1)`.roles`, extending [`ViewPolicyDecl`](#viewpolicydecl) with optional `seatLabels`, `guide`, and `brief` (`BriefPiece[]` or [`RoleBriefMapDecl`](#rolebriefmapdecl)) from [`role`](spec-core.md#role). See [Role](../learn/02-protocols-and-needs.md#role).

### `CheckObserveDecl`

```ts
import type { CheckObserveDecl, JsonObject } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<CheckObserveDecl, { readonly observer: string; readonly params: JsonObject }> = true;
```

Observer binding `{ observer, params }` attached to [`CheckDecl`](#checkdecl)`.observe` for checks observed from the world via [`check`](spec-core.md#check). See [Observer](../learn/04-world-and-powers.md#observer).

### `CheckDecl`

```ts
import type { CheckDecl, CheckObserveDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<CheckDecl, { readonly input: string; readonly evaluator?: string; readonly observe?: CheckObserveDecl; readonly advisory?: boolean; readonly guide?: string }> = true;
```

Compiled check entry in [`TelarSpecV1`](#telarspecv1)`.checks`, pairing its `input` schema name with an optional `evaluator`, [`CheckObserveDecl`](#checkobservedecl), `advisory` flag (omitted when false), and `guide` from [`check`](spec-core.md#check). See [Check](../learn/02-protocols-and-needs.md#check) and [Evaluator](../learn/04-world-and-powers.md#evaluator).

### `ActionDecl`

```ts
import type { ActionDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ActionDecl, { readonly input: string; readonly output: string; readonly class?: string; readonly revert?: string; readonly release?: string; readonly reversible?: boolean; readonly guide?: string }> = true;
```

Compiled action entry in [`TelarSpecV1`](#telarspecv1)`.actions`, naming `input` and `output` schemas plus optional authorization `class`, `revert`, `release`, `reversible`, and `guide` (see [Actions](actions.md)). See [Action](../learn/02-protocols-and-needs.md#action), [Revert](../learn/04-world-and-powers.md#revert), and [Release](../learn/04-world-and-powers.md#release).

### `MessageFieldName`

```ts
import type { MessageFieldName } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<MessageFieldName, "id" | "kind" | "toRole" | "case"> = true;
```

Message metadata field name (`"id" | "kind" | "toRole" | "case"`) referenced by [`MissArgDecl`](#missargdecl) and constructed through [`msg`](spec-core.md#msg). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `MissArgDecl`

```ts
import type { JsonValue, MessageFieldName, MissArgDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<MissArgDecl, { readonly $message: MessageFieldName } | { readonly $literal: JsonValue }> = true;
```

Compiled data-map expression (`$message` or `$literal`) used in the `"open"` branch of [`MissActionDecl`](#missactiondecl), lowered from [`openOnMiss`](spec-core.md#openonmiss). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `MissActionDecl`

```ts
import type { MissActionDecl, MissArgDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<MissActionDecl, { readonly kind: "redeliver" } | { readonly kind: "open"; readonly protocol: string; readonly forRole: string; readonly dataMap: Readonly<Record<string, MissArgDecl>> }> = true;
```

Compiled escalation action taken when an acknowledgment deadline expires (`"redeliver"` or `"open"` a protocol case), lowered from [`redeliver`](spec-core.md#redeliver) and [`openOnMiss`](spec-core.md#openonmiss). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `SpecAckDecl`

```ts
import type { MissActionDecl, NonEmpty, SpecAckDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SpecAckDecl, { readonly kind: "none" } | { readonly kind: "read"; readonly within: number; readonly onMiss: NonEmpty<MissActionDecl> } | { readonly kind: "answer"; readonly shape: string; readonly within: number; readonly onMiss: NonEmpty<MissActionDecl> }> = true;
```

Compiled acknowledgment policy (`"none"`, `"read"`, or `"answer"`) stored on [`MessageDecl`](#messagedecl)`.ack` and [`ProtocolDecl`](#protocoldecl)`.acks`, lowered from [`ack`](spec-core.md#ack). See [Acknowledgment](../learn/03-roles-seats-and-views.md#acknowledgment).

### `MessageDecl`

```ts
import type { MessageDecl, SpecAckDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<MessageDecl, { readonly payload: string; readonly template: string; readonly ack: SpecAckDecl }> = true;
```

Compiled message kind in [`TelarSpecV1`](#telarspecv1)`.messages`, pairing `payload` schema id, `template` string (from [`guide`](spec-core.md#guide), rendered by the engine at emission), and [`SpecAckDecl`](#specackdecl) from [`message`](spec-core.md#message). See [Message](../learn/03-roles-seats-and-views.md#message).

## Protocols, steps, needs, effects, and bounds

### `ArgValue`

```ts
import type { ArgValue, JsonValue } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ArgValue, { readonly $field: string } | { readonly $answer: string } | { readonly $seat: "id" | "role" } | { readonly $cause: "fact" } | { readonly $case: "id" } | { readonly $literal: JsonValue }> = true;
```

Compiled wire value expression (`$field`, `$answer`, `$seat`, `$cause`, `$case`, or `$literal`) used in [`NeedDecl`](#needdecl) and [`EffectDecl`](#effectdecl), lowered from the value-ref constructors in [Spec schema and values](spec-schema.md#case-fields-and-value-refs). See [Effect](../learn/02-protocols-and-needs.md#effect).

### `ChildFilterDecl`

```ts
import type { ChildFilterDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ChildFilterDecl, { readonly childField: string; readonly parentField: string }> = true;
```

Compiled field-equality filter `{ childField, parentField }` on `"children"` variants of [`NeedDecl`](#needdecl), lowered from [`childrenEnded`](spec-core.md#childrenended), [`childrenIn`](spec-core.md#childrenin), [`childrenEndedIn`](spec-core.md#childrenendedin), and [`anyChildEndedIn`](spec-core.md#anychildendedin). See [Need](../learn/02-protocols-and-needs.md#need).

### `SeatLabelNeedDecl`

```ts
import type { NonEmpty, SeatLabelNeedDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SeatLabelNeedDecl, { readonly key: string; readonly values: NonEmpty<string> }> = true;
```

Compiled `{ key, values }` seat-label gate on `"answer"` variants of [`NeedDecl`](#needdecl), lowered from [`answer`](spec-core.md#answer). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `NeedDecl`

```ts
import type { ArgValue, ChildFilterDecl, NeedDecl, NonEmpty, SeatLabelNeedDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<
  NeedDecl,
  | { readonly kind: "check"; readonly check: string; readonly args: Readonly<Record<string, ArgValue>>; readonly expect?: boolean; readonly guide?: string }
  | { readonly kind: "any"; readonly of: readonly [NeedDecl, NeedDecl, ...NeedDecl[]]; readonly guide?: string }
  | { readonly kind: "answer"; readonly roles: NonEmpty<string>; readonly shape: string; readonly variants?: NonEmpty<string>; readonly seatLabel?: SeatLabelNeedDecl; readonly guide?: string }
  | { readonly kind: "authorization"; readonly class: string; readonly guide?: string }
  | { readonly kind: "authorization"; readonly classFromCaseField: string; readonly allowedClasses: NonEmpty<string>; readonly guide?: string }
  | { readonly kind: "children"; readonly protocol?: string; readonly condition: "ended"; readonly where?: ChildFilterDecl; readonly allowEmpty: boolean; readonly guide?: string }
  | { readonly kind: "children"; readonly protocol?: string; readonly condition: "state"; readonly state: string; readonly where?: ChildFilterDecl; readonly allowEmpty: boolean; readonly guide?: string }
  | { readonly kind: "children"; readonly protocol?: string; readonly condition: "ended-in"; readonly state: string; readonly where?: ChildFilterDecl; readonly allowEmpty: boolean; readonly replacements?: string; readonly guide?: string }
  | { readonly kind: "children"; readonly protocol?: string; readonly condition: "ended-in"; readonly states: NonEmpty<string>; readonly where?: ChildFilterDecl; readonly allowEmpty: boolean; readonly replacements?: string; readonly guide?: string }
  | { readonly kind: "children"; readonly protocol?: string; readonly condition: "any-ended-in"; readonly state: string; readonly where?: ChildFilterDecl; readonly allowEmpty: false; readonly guide?: string }
  | { readonly kind: "children"; readonly protocol?: string; readonly condition: "any-ended-in"; readonly states: NonEmpty<string>; readonly where?: ChildFilterDecl; readonly allowEmpty: false; readonly guide?: string }
  | { readonly kind: "message"; readonly messageKind: string; readonly fromRoles: NonEmpty<string>; readonly guide?: string }
  | { readonly kind: "bound-reached"; readonly step: string; readonly guide?: string }
  | { readonly kind: "cases-ended"; readonly field: string; readonly guide?: string }
  | { readonly kind: "parent"; readonly parentField: string; readonly op: "eq" | "ne"; readonly childField: string; readonly guide?: string }
  | { readonly kind: "slot"; readonly slot: string; readonly guide?: string }
> = true;
```

Discriminated union of all compiled step-need wire forms (`"check"`, `"any"`, `"answer"`, `"authorization"`, `"children"`, `"message"`, `"bound-reached"`, `"cases-ended"`, `"parent"`, `"slot"`), lowered from the need constructors in [Spec core](spec-core.md#protocols-steps-needs-and-effects). See [Need](../learn/02-protocols-and-needs.md#need).

### `EffectDecl`

```ts
import type { ArgValue, EffectDecl, RecordMode } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<
  EffectDecl,
  | { readonly kind: "record-data"; readonly mode: RecordMode; readonly targetField: string; readonly fromAnswerField: string }
  | { readonly kind: "record-data"; readonly mode: RecordMode; readonly targetField: string; readonly value: ArgValue }
  | { readonly kind: "record-data"; readonly mode: RecordMode; readonly targetField: string; readonly valueMap: Readonly<Record<string, ArgValue>> }
  | { readonly kind: "open-child"; readonly protocol: string; readonly under?: string; readonly forRole: string; readonly seatScopeFromField?: string; readonly dataMap: Readonly<Record<string, ArgValue>> }
  | { readonly kind: "emit-message"; readonly messageKind: string; readonly toRole: string; readonly payloadMap?: Readonly<Record<string, ArgValue>> }
  | { readonly kind: "call-action"; readonly action: string; readonly args: Readonly<Record<string, ArgValue>> }
  | { readonly kind: "cancel-children"; readonly reason: ArgValue }
> = true;
```

Discriminated union of compiled step-effect wire forms (`"record-data"`, `"open-child"`, `"emit-message"`, `"call-action"`, `"cancel-children"`), lowered from [`set`](spec-core.md#set), [`append`](spec-core.md#append), [`openChild`](spec-core.md#openchild), [`emit`](spec-core.md#emit), action calls, and [`cancelChildren`](spec-core.md#cancelchildren). See [Effect](../learn/02-protocols-and-needs.md#effect).

### `BoundByFieldDecl`

```ts
import type { BoundByFieldDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<BoundByFieldDecl, { readonly field: string; readonly values: Readonly<Record<string, number>> }> = true;
```

Compiled per-field limit override table `{ field, values }` inside [`BoundDecl`](#bounddecl)`.byField`, lowered from [`bound`](spec-core.md#bound). See [Bound](../learn/02-protocols-and-needs.md#bound).

### `BoundDecl`

```ts
import type { BoundByFieldDecl, BoundDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<BoundDecl, { readonly max: number; readonly byField?: BoundByFieldDecl; readonly onLimit: string; readonly guide?: string }> = true;
```

Compiled loop bound `{ max, byField?, onLimit, guide? }` stored inline on [`StepDecl`](#stepdecl)`.bound` or shared under [`ProtocolDecl`](#protocoldecl)`.bounds`, lowered from [`bound`](spec-core.md#bound). See [Bound](../learn/02-protocols-and-needs.md#bound).

### `BoundRefDecl`

```ts
import type { BoundRefDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<BoundRefDecl, { readonly ref: string }> = true;
```

Wire reference `{ ref }` from [`StepDecl`](#stepdecl)`.bound` to a named shared [`BoundDecl`](#bounddecl) in [`ProtocolDecl`](#protocoldecl)`.bounds`. See [Bound](../learn/02-protocols-and-needs.md#bound).

### `StepBoundDecl`

```ts
import type { BoundDecl, BoundRefDecl, StepBoundDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<StepBoundDecl, BoundDecl | BoundRefDecl> = true;
```

Union of an inline [`BoundDecl`](#bounddecl) or a shared [`BoundRefDecl`](#boundrefdecl) attached to [`StepDecl`](#stepdecl)`.bound`. See [Bound](../learn/02-protocols-and-needs.md#bound).

### `StepDecl`

```ts
import type { EffectDecl, NeedDecl, StepBoundDecl, StepDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<StepDecl, { readonly name: string; readonly from: string; readonly to: string; readonly needs: readonly NeedDecl[]; readonly then: readonly EffectDecl[]; readonly bound?: StepBoundDecl; readonly order?: string; readonly optional?: boolean; readonly guide?: string }> = true;
```

Compiled state transition inside [`ProtocolDecl`](#protocoldecl)`.steps`, lowered from [`step`](spec-core.md#step) with `name`, `from`, `to`, `needs`, `then`, and optional `bound`, `order`, `optional`, and `guide`. See [Step](../learn/01-why-telar.md#step).

### `FieldByFieldDecl`

```ts
import type { FieldByFieldDecl, JsonValue } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<FieldByFieldDecl, { readonly field: string; readonly values: Readonly<Record<string, JsonValue>> }> = true;
```

Compiled lookup table `{ field, values }` used by the `byField` variant of [`EngineManagedFieldPolicy`](#enginemanagedfieldpolicy), lowered from [`engine`](spec-schema.md#engine). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `EngineManagedFieldPolicy`

```ts
import type { EngineManagedFieldPolicy, FieldByFieldDecl, JsonValue } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<EngineManagedFieldPolicy, { readonly default?: JsonValue; readonly allowFromParentEffect?: boolean } | { readonly byField: FieldByFieldDecl; readonly default: JsonValue; readonly allowFromParentEffect?: false } | { readonly digestOf: string; readonly allowFromParentEffect?: boolean } | { readonly fromPredecessor: string; readonly allowFromParentEffect?: false }> = true;
```

Compiled policy in [`ProtocolDecl`](#protocoldecl)`.engineManagedFields` declaring how the engine initializes a case field (`default`, `byField`, `digestOf`, or `fromPredecessor`), lowered from [`engine`](spec-schema.md#engine). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `WithdrawDecl`

```ts
import type { EffectDecl, NonEmpty, WithdrawDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<WithdrawDecl, { readonly roles: NonEmpty<string>; readonly states?: NonEmpty<string>; readonly then: readonly EffectDecl[]; readonly guide?: string }> = true;
```

Compiled withdraw rule on [`ProtocolDecl`](#protocoldecl)`.withdraw`, lowered from [`protocol`](spec-core.md#protocol) with authorized `roles`, optional allowed non-final `states`, cleanup `then` effects, and optional `guide`. See [Withdraw](../learn/02-protocols-and-needs.md#withdraw) and [`telar withdraw`](cli.md#telar-withdraw).

### `ProtocolDecl`

```ts
import type { BoundDecl, BriefPiece, DisplayDecl, EngineManagedFieldPolicy, NonEmpty, ProtocolDecl, SpecAckDecl, StepDecl, ViewPolicyDecl, WithdrawDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ProtocolDecl, { readonly states: readonly [string, string, ...string[]]; readonly start: string; readonly final: NonEmpty<string>; readonly standing?: readonly string[]; readonly orderBy?: string; readonly slots?: Readonly<Record<string, NonEmpty<string>>>; readonly data: string; readonly openData?: string; readonly engineManagedFields?: Readonly<Record<string, EngineManagedFieldPolicy>>; readonly predecessorField?: string; readonly predecessorProtocol?: string; readonly roleViews?: Readonly<Record<string, ViewPolicyDecl>>; readonly brief?: readonly BriefPiece[]; readonly roleBriefs?: Readonly<Record<string, readonly BriefPiece[]>>; readonly display?: DisplayDecl; readonly guide?: string; readonly children: readonly string[]; readonly bounds?: Readonly<Record<string, BoundDecl>>; readonly acks?: Readonly<Record<string, SpecAckDecl>>; readonly upcaster?: string; readonly withdraw?: WithdrawDecl; readonly steps: NonEmpty<StepDecl> }> = true;
```

Compiled protocol in [`TelarSpecV1`](#telarspecv1)`.protocols`, lowered from [`protocol`](spec-core.md#protocol) with states, optional named `slots`, case data schema ids, engine-managed fields, view/brief/ack overrides, optional [`DisplayDecl`](#displaydecl), child protocols, shared bounds, optional [`WithdrawDecl`](#withdrawdecl), and steps. See [Protocol](../learn/01-why-telar.md#protocol).

## Roster, seating, and grants

### `FallbackSeatBindingDecl`

```ts
import type { EffortLevel, FallbackSeatBindingDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<FallbackSeatBindingDecl, { readonly provider: string; readonly model: string; readonly effort: EffortLevel }> = true;
```

Provider, model, and [`EffortLevel`](#effortlevel) tuple used as the base and optional `fallback` of [`SeatBindingDecl`](#seatbindingdecl). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `SeatBindingDecl`

```ts
import type { EffortLevel, FallbackSeatBindingDecl, SeatBindingDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SeatBindingDecl, { readonly provider: string; readonly model: string; readonly effort: EffortLevel; readonly fallback?: FallbackSeatBindingDecl }> = true;
```

Per-role seating entry in [`RosterDecl`](#rosterdecl)`.seating` and [`RosterInput`](spec-types.md#rosterinput)`.seating`, extending [`FallbackSeatBindingDecl`](#fallbackseatbindingdecl) with an optional `fallback`. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `NetworkScheme`

```ts
import type { NetworkScheme } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<NetworkScheme, "http" | "https"> = true;
```

Allowed URL scheme (`"http" | "https"`) on [`NetworkGrantDecl`](#networkgrantdecl)`.scheme`. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `HttpMethod`

```ts
import type { HttpMethod } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<HttpMethod, "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD"> = true;
```

Allowed HTTP verb on [`NetworkGrantDecl`](#networkgrantdecl)`.methods`. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `ProcessGrantDecl`

```ts
import type { ProcessGrantDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ProcessGrantDecl, { readonly executable: string; readonly args?: readonly string[] | undefined; readonly argsPrefix?: readonly string[] | undefined }> = true;
```

Process-execution allowlist rule inside [`GranteeGrantsDecl`](#granteegrantsdecl)`.process`, naming an `executable` and optional exact `args` or `argsPrefix`. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `RootGrantDecl`

```ts
import type { RootGrantDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<RootGrantDecl, { readonly root: string }> = true;
```

Named root exposure `{ root }` inside [`GranteeGrantsDecl`](#granteegrantsdecl)`.roots`, making that root's path available in [`WorldPowers`](#worldpowers)`.roots`. See [Granted root](../learn/05-versions-and-queries.md#granted-root).

### `FilesGrantMode`

```ts
import type { FilesGrantMode } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<FilesGrantMode, "read" | "read-write"> = true;
```

Access mode (`"read" | "read-write"`) for a [`FilesGrantDecl`](#filesgrantdecl) root grant. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `FilesGrantDecl`

```ts
import type { FilesGrantDecl, FilesGrantMode } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<FilesGrantDecl, { readonly root: string; readonly mode?: FilesGrantMode | undefined }> = true;
```

Filesystem grant `{ root, mode? }` inside [`GranteeGrantsDecl`](#granteegrantsdecl)`.files`, authorizing [`WorldFilesPower`](#worldfilespower) access under `root`. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants) and [Granted root](../learn/05-versions-and-queries.md#granted-root).

### `NetworkGrantDecl`

```ts
import type { HttpMethod, NetworkGrantDecl, NetworkScheme, NonEmpty } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<NetworkGrantDecl, { readonly scheme?: NetworkScheme | undefined; readonly authority: string; readonly methods?: NonEmpty<HttpMethod> | undefined; readonly pathPrefixes?: NonEmpty<string> | undefined; readonly secrets?: readonly string[] | undefined }> = true;
```

Outbound HTTP allowlist rule inside [`GranteeGrantsDecl`](#granteegrantsdecl)`.network`, scoping `authority`, optional `scheme`, `methods`, `pathPrefixes`, and allowed bearer `secrets` (`"env:NAME"` or `"github:token"` for `https://api.github.com`). See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants) and [Grants and secrets](actions.md#grants-and-secrets).

### `GitGrantDecl`

```ts
import type { GitGrantDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<GitGrantDecl, { readonly repos?: readonly string[] | undefined; readonly pushBranches?: readonly string[] | undefined }> = true;
```

Git repository and push-branch allowlist `{ repos?, pushBranches? }` inside [`GranteeGrantsDecl`](#granteegrantsdecl)`.git`. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `GranteeGrantsDecl`

```ts
import type { FilesGrantDecl, GitGrantDecl, GranteeGrantsDecl, NetworkGrantDecl, ProcessGrantDecl, RootGrantDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<GranteeGrantsDecl, { readonly process?: readonly ProcessGrantDecl[] | undefined; readonly roots?: readonly RootGrantDecl[] | undefined; readonly files?: readonly FilesGrantDecl[] | undefined; readonly network?: readonly NetworkGrantDecl[] | undefined; readonly clock?: boolean | undefined; readonly read?: boolean | undefined; readonly instances?: readonly string[] | undefined; readonly git?: GitGrantDecl | undefined }> = true;
```

Per-namespace power grant bundle in [`RosterDecl`](#rosterdecl)`.grants` and [`RosterInput`](spec-types.md#rosterinput)`.grants`, authorizing `process`, `roots`, `files`, `network`, `clock`, `read`, `instances`, and `git`. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `RoleBindingDecl`

```ts
import type { RoleBindingDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<RoleBindingDecl<"repo", "work">, { readonly by: "case" } | { readonly by: "all" } | { readonly by: "field"; readonly field: "repo" } | { readonly by: "ancestor"; readonly protocol: "work" }> = true;
```

Seat-binding scope rule (`"case"`, `"all"`, `"field"`, or `"ancestor"`) in [`RosterDecl`](#rosterdecl)`.bindings` and [`RosterInput`](spec-types.md#rosterinput)`.bindings`, parameterized by field and protocol name unions. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RosterDecl`

```ts
import type { GranteeGrantsDecl, RoleBindingDecl, RosterDecl, SeatBindingDecl } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<RosterDecl, { readonly seating: Readonly<Record<string, SeatBindingDecl>>; readonly bindings?: Readonly<Record<string, RoleBindingDecl>>; readonly caps: Readonly<Record<string, number>>; readonly spendCapUsd?: number; readonly grants: Readonly<Record<string, GranteeGrantsDecl>>; readonly slots?: Readonly<Record<string, number | { readonly limit: number; readonly reserved: number }>> }> = true;
```

Compiled roster section of [`TelarSpecV1`](#telarspecv1)`.roster`, lowered from [`RosterInput`](spec-types.md#rosterinput) with `seating`, optional `bindings`, `caps`, optional `spendCapUsd`, `grants`, and optional named [slot](../learn/02-protocols-and-needs.md#slot) `slots`. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

## World powers

### `WorldProcessRequest`

```ts
import type { WorldProcessRequest } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<WorldProcessRequest, { readonly executable: string; readonly args?: readonly string[]; readonly stdin?: string; readonly env?: Readonly<Record<string, string>>; readonly cwd?: string; readonly timeoutMs?: number }> = true;
```

Request passed to [`WorldPowers`](#worldpowers)`.process`, naming `executable` plus optional `args`, `stdin`, `env`, `cwd`, and `timeoutMs` (positive finite integer milliseconds clamped to the remaining outer call deadline—[`seating.wakeTimeoutMs`](runners.md#seating) / [`seating.pollTimeoutMs`](runners.md#seating) for runner calls, or 10 s for other points; `0`, negative, non-integer, and non-finite values are rejected with `RUNNER_ERROR`). See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `WorldProcessResult`

```ts
import type { WorldProcessResult } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<WorldProcessResult, { readonly exitCode: number; readonly stdout: string; readonly stderr: string; readonly startedAt: string; readonly endedAt: string }> = true;
```

Result returned by [`WorldPowers`](#worldpowers)`.process`, carrying `exitCode`, captured `stdout`/`stderr`, and UTC timestamps `startedAt` and `endedAt`. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `WorldHttpMethod`

```ts
import type { WorldHttpMethod } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<WorldHttpMethod, "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD"> = true;
```

HTTP verb union accepted by [`WorldNetworkRequest`](#worldnetworkrequest)`.method`. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `WorldNetworkRequest`

```ts
import type { WorldHttpMethod, WorldNetworkRequest } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<WorldNetworkRequest, { readonly url: string; readonly method?: WorldHttpMethod; readonly headers?: Readonly<Record<string, string>>; readonly body?: string; readonly bearerSecret?: string; readonly timeoutMs?: number }> = true;
```

Request passed to [`WorldPowers`](#worldpowers)`.network`, carrying `url` plus optional `method`, `headers`, `body`, `bearerSecret` (`"env:NAME"` or `"github:token"` for `https://api.github.com` from observers, actions, and `install:warn`, resolved in Rust after grant checks), and `timeoutMs`. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants) and [Grants and secrets](actions.md#grants-and-secrets).

### `WorldNetworkResponse`

```ts
import type { WorldNetworkResponse } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<WorldNetworkResponse, { readonly status: number; readonly headers: Readonly<Record<string, string>>; readonly body: string; readonly startedAt: string; readonly endedAt: string }> = true;
```

Response returned by [`WorldPowers`](#worldpowers)`.network`, with HTTP `status`, lowercased `headers`, `body`, and UTC timestamps `startedAt` and `endedAt`. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `WorldFilesPower`

```ts
import type { WorldFilesPower } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<WorldFilesPower, { readonly read: (root: string, path: string) => string | undefined; readonly write: (root: string, path: string, content: string) => void; readonly remove: (root: string, path: string) => boolean; readonly removeDir: (root: string, path: string) => boolean; readonly checkWritable: (root: string, path?: string) => void }> = true;
```

Root-scoped filesystem facade (`read`, `write`, `remove`, `removeDir`, `checkWritable`) exposed on [`WorldPowers`](#worldpowers)`.files` and constructed in tests by [`fakeFiles`](spec-core.md#fakefiles). See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants) and [Granted root](../learn/05-versions-and-queries.md#granted-root).

### `FakeFilesInput`

```ts
import type { FakeFilesInput } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<FakeFilesInput, { readonly roots?: Readonly<Record<string, Readonly<Record<string, string>>>>; readonly readOnly?: readonly string[] }> = true;
```

Initial roots and read-only root list accepted by [`fakeFiles`](spec-core.md#fakefiles) for unit testing filesystem extensions. See [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `WorldPowers`

```ts
import type { Read, WorldFilesPower, WorldNetworkRequest, WorldNetworkResponse, WorldPowers, WorldProcessRequest, WorldProcessResult } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<WorldPowers, { readonly process: (req: WorldProcessRequest) => WorldProcessResult; readonly files: WorldFilesPower; readonly network: (req: WorldNetworkRequest) => WorldNetworkResponse; readonly read: Read; readonly roots: Readonly<Record<string, string>> }> = true;
```

Granted runtime powers bundle (`process`, `files`, `network`, `read`, `roots`) passed to runners, sources, observers, and actions; the live facade is returned by [`hostWorldPowers`](spec-core.md#hostworldpowers). See [World](../learn/04-world-and-powers.md#world) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

## Read surface

### `ReadSeatsFilter`

```ts
import type { ReadSeatsFilter } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ReadSeatsFilter, { readonly role?: string | undefined; readonly eligibleFor?: string | undefined }> = true;
```

Optional filter `{ role?, eligibleFor? }` accepted by [`Read`](#read)`.seats` to narrow returned active seats. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [View](../learn/03-roles-seats-and-views.md#view).

### `InstanceCaseStatus`

```ts
import type { InstanceCaseStatus } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<InstanceCaseStatus, { readonly exists: boolean; readonly phase?: "open" | "closed" | "cancelled"; readonly state?: string; readonly waitingOn?: readonly string[] }> = true;
```

Read-only metadata snapshot returned by [`Read`](#read)`.instanceCase(instance, caseId)` for a case in another registered instance without exposing case data (`exists`, plus optional `phase`, `state`, and `waitingOn` roles when present). See [Instance](../learn/05-versions-and-queries.md#instance) and [View](../learn/03-roles-seats-and-views.md#view).

### `Read`

```ts
import type { InstanceCaseStatus, Query, QueryArgInput, QueryArgs, Read, ReadSeatsFilter, ShowCase, ShowSeat } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<Read, { readonly case: (id: string) => ShowCase | undefined; readonly lineage: (id: string) => readonly ShowCase[]; readonly seats: (filter?: ReadSeatsFilter) => readonly ShowSeat[]; readonly query: <Row, A extends QueryArgs>(query: Query<Row, A>, args: QueryArgInput<A>) => readonly Row[]; readonly rules: () => unknown; readonly instanceCase: (instance: string, caseId: string) => InstanceCaseStatus }> = true;
```

Principal-scoped read-only trail facade (`case`, `lineage`, `seats`, `query`, `rules`, `instanceCase`) exposed on [`WorldPowers`](#worldpowers)`.read` and constructed in tests by [`fakeRead`](spec-core.md#fakeread). See [View](../learn/03-roles-seats-and-views.md#view) and [Query](../learn/05-versions-and-queries.md#query).

### `FakeReadSeat`

```ts
import type { FakeReadSeat, ShowSeatBinding } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<FakeReadSeat, { readonly id: string; readonly role: string; readonly binding: ShowSeatBinding; readonly labels: Readonly<Record<string, string>>; readonly phase: "active" | "closed"; readonly holder?: Readonly<Record<string, string>> | undefined; readonly eligibleFor: readonly string[] }> = true;
```

Test seat record passed to [`fakeRead`](spec-core.md#fakeread), extending [`ShowSeat`](#showseat) with `eligibleFor` case ids for `read.seats` filtering. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [View](../learn/03-roles-seats-and-views.md#view).

## Send hooks

### `SendOrigin`

```ts
import type { SendOrigin } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SendOrigin, { readonly _tag: "Step"; readonly step: string } | { readonly _tag: "Seat"; readonly seat: string; readonly role: string }> = true;
```

Tagged message provenance (`"Step"` or `"Seat"`) carried on the `"Message"` variant of [`SendHookSubject`](#sendhooksubject) and decoded by [`decodeSendHookArgs`](spec-core.md#decodesendhookargs). See [Send hook](../learn/03-roles-seats-and-views.md#send-hook).

### `SendHookSubject`

```ts
import type { SendHookSubject, SendOrigin } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SendHookSubject, { readonly _tag: "Message"; readonly message: string; readonly messageKind: string; readonly origin?: SendOrigin } | { readonly _tag: "Draft"; readonly shape: string; readonly variant?: string }> = true;
```

Tagged subject (`"Message"` delivery or `"Draft"` answer gate) inside [`SendHookArgs`](#sendhookargs)`.subject`, decoded by [`decodeSendHookArgs`](spec-core.md#decodesendhookargs). See [Send hook](../learn/03-roles-seats-and-views.md#send-hook).

### `SendHookCase`

```ts
import type { SendHookCase } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SendHookCase, { readonly id: string; readonly protocol: string; readonly project?: string; readonly scope?: string }> = true;
```

Case metadata (`id`, `protocol`, optional `project` and `scope`) inside [`SendHookArgs`](#sendhookargs)`.case`, decoded by [`decodeSendHookArgs`](spec-core.md#decodesendhookargs). See [Case](../learn/01-why-telar.md#case) and [Send hook](../learn/03-roles-seats-and-views.md#send-hook).

### `SendHookSeat`

```ts
import type { SendHookSeat } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SendHookSeat, { readonly id: string; readonly role: string; readonly labels: Readonly<Record<string, string>> }> = true;
```

Target seat descriptor (`id`, `role`, `labels`) inside [`SendHookArgs`](#sendhookargs)`.seat`, decoded by [`decodeSendHookArgs`](spec-core.md#decodesendhookargs). See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Send hook](../learn/03-roles-seats-and-views.md#send-hook).

### `SendHookArgs`

```ts
import type { SendHookArgs, SendHookCase, SendHookSeat, SendHookSubject } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SendHookArgs, { readonly subject: SendHookSubject; readonly case: SendHookCase; readonly toRole: string; readonly seat: SendHookSeat; readonly rendered: string }> = true;
```

Validated argument object passed to a `hook:<ns>.<name>` send hook and returned by [`decodeSendHookArgs`](spec-core.md#decodesendhookargs), combining `subject`, `case`, `toRole`, `seat`, and `rendered` text. See [Send hook](../learn/03-roles-seats-and-views.md#send-hook).

### `SendVerdict`

```ts
import type { SendVerdict } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<SendVerdict, { readonly allow: true } | { readonly allow: false; readonly reason: string }> = true;
```

Decision returned by a send hook and validated by [`decodeSendVerdict`](spec-core.md#decodesendverdict): either `{ allow: true }` or `{ allow: false, reason }`. See [Send hook](../learn/03-roles-seats-and-views.md#send-hook).

## Show view

### `ShowCase`

```ts
import type { ShowCase } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ShowCase, { readonly id: string; readonly protocol: string; readonly parent: string | null; readonly scope: string | null; readonly state: string; readonly phase: "open" | "final-pending-effects" | "closed" | "cancelled"; readonly data: Readonly<Record<string, unknown>> }> = true;
```

Case projection returned by [`Read`](#read)`.case` and [`Read`](#read)`.lineage`, carrying `id`, `protocol`, `parent`, `scope`, `state`, `phase`, and `data`. See [Case](../learn/01-why-telar.md#case) and [View](../learn/03-roles-seats-and-views.md#view).

### `ShowSeatBinding`

```ts
import type { ShowSeatBinding } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ShowSeatBinding, { readonly kind: "case"; readonly case: string } | { readonly kind: "all" } | { readonly kind: "field"; readonly field: string; readonly value: string } | { readonly kind: "ancestor"; readonly protocol: string; readonly case: string }> = true;
```

Resolved seat-binding key (`"case"`, `"all"`, `"field"`, or `"ancestor"`) on [`ShowSeat`](#showseat)`.binding` in `telar.show/1` and [`Read`](#read)`.seats`. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `ShowSeat`

```ts
import type { ShowSeat, ShowSeatBinding } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<ShowSeat, { readonly id: string; readonly role: string; readonly binding: ShowSeatBinding; readonly labels: Readonly<Record<string, string>>; readonly phase: "active" | "closed"; readonly holder?: Readonly<Record<string, string>> | undefined }> = true;
```

Seat projection rendered by `telar.show/1` and returned by [`Read`](#read)`.seats`, carrying `id`, `role`, `binding`, `labels`, `phase`, and optional runner `holder`. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [View](../learn/03-roles-seats-and-views.md#view).

## Standard Schema v1

### `StandardSchemaIssuePath`

```ts
import type { StandardSchemaIssuePath } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<StandardSchemaIssuePath, readonly (PropertyKey | { readonly key: PropertyKey })[]> = true;
```

Field-path segment list on [`StandardSchemaIssue`](#standardschemaissue)`.path`, allowing plain `PropertyKey` items or `{ key: PropertyKey }` path objects. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StandardSchemaIssue`

```ts
import type { StandardSchemaIssue, StandardSchemaIssuePath } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<StandardSchemaIssue, { readonly message: string; readonly path?: StandardSchemaIssuePath | undefined }> = true;
```

Single validation failure `{ message, path? }` inside the `issues` branch of [`StandardSchemaResult`](#standardschemaresult). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StandardSchemaResult`

```ts
import type { StandardSchemaIssue, StandardSchemaResult } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<StandardSchemaResult<{ readonly id: string }>, { readonly value: { readonly id: string }; readonly issues?: undefined } | { readonly issues: readonly StandardSchemaIssue[] }> = true;
```

Resolved result union of [`StandardSchema`](#standardschema)`["~standard"].validate(value)` (`validate(value)` itself may return `StandardSchemaResult<Output>` or `PromiseLike<StandardSchemaResult<Output>>`): either `{ value }` on success or `{ issues }` on validation failure. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `StandardSchema`

```ts
import type { StandardSchema, StandardSchemaResult } from "telar/spec";
type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never;
export const check: Eq<StandardSchema<{ readonly id: string }>, { readonly "~standard": { readonly version: 1; readonly vendor: string; readonly validate: (value: unknown) => StandardSchemaResult<{ readonly id: string }> | PromiseLike<StandardSchemaResult<{ readonly id: string }>> } }> = true;
```

Standard Schema v1 validator contract accepted by runners ([Seat runners](runners.md)), sources ([Sources](sources.md)), observer `params` ([Observers](observers.md)), and view arguments (`ViewArg.schema` in [Queries and views](queries.md); view rows use the separate [`ViewRowSchema`](queries.md#viewrowschema)). At runtime, telar requires synchronous validation results and rejects async `PromiseLike` returns across all of these seams, including observer `params` (which throw `ObserverError` with code `INVALID_OBSERVER`). See [Schema](../learn/02-protocols-and-needs.md#schema), [Runner](../learn/04-world-and-powers.md#runner), [Observer](../learn/04-world-and-powers.md#observer), and [Query](../learn/05-versions-and-queries.md#query).

# Spec schema and values

The `telar/spec` schema and value-ref surface declares [schemas](../learn/02-protocols-and-needs.md#schema), named [contracts](../learn/02-protocols-and-needs.md#contract), [case](../learn/01-why-telar.md#case) data tables, and typed references used in [protocol](../learn/01-why-telar.md#protocol) [steps](../learn/01-why-telar.md#step). Core protocol and runtime builders live in [Spec core](spec-core.md).

## Schemas and contracts

### `t`

```ts
import {
  t,
  type AnnotationsInput, type AnyStructType, type AnyTypeDef, type ArrayOpts,
  type BooleanOpts, type Brand, type FieldSchemaMap, type FlattenedUnionType,
  type Infer, type NonEmpty, type NumberOpts, type OptionalType, type StringOpts,
  type StructGuideOpts, type StructType, type TaggedGuideOpts, type TaggedStructType,
  type TypeDef, type UnionMemberInput, type UnionOpts, type UnionType,
} from "telar/spec";

t satisfies {
  readonly string: <const B extends string = never>(opts?: StringOpts<B>) => TypeDef<[B] extends [never] ? string : Brand<string, B>>;
  readonly number: <const B extends string = never>(opts?: NumberOpts<B>) => TypeDef<[B] extends [never] ? number : Brand<number, B>>;
  readonly int: <const B extends string = never>(opts?: Omit<NumberOpts<B>, "integer">) => TypeDef<[B] extends [never] ? number : Brand<number, B>>;
  readonly boolean: <const B extends string = never>(opts?: BooleanOpts<B>) => TypeDef<[B] extends [never] ? boolean : Brand<boolean, B>>;
  readonly literal: <const V extends string | number | boolean>(value: V, opts?: AnnotationsInput) => TypeDef<V>;
  readonly enum: <const V extends string>(values: NonEmpty<V>, opts?: AnnotationsInput) => TypeDef<V>;
  readonly array: <S extends AnyTypeDef, const NE extends boolean = false>(item: S, opts?: ArrayOpts<NE>) => TypeDef<NE extends true ? NonEmpty<Infer<S>> : readonly Infer<S>[]>;
  readonly struct: <F extends FieldSchemaMap>(fields: F, opts?: StructGuideOpts<F>) => StructType<F>;
  readonly tagged: <const Tag extends string, F extends FieldSchemaMap, const TagKey extends string = "_tag">(tagValue: Tag, fields: F, opts?: TaggedGuideOpts<F, TagKey>) => TaggedStructType<Tag, F, TagKey>;
  readonly union: <V extends Readonly<Record<string, FieldSchemaMap | AnyStructType>>, const TagKey extends string = "_tag">(variants: V, opts?: UnionOpts & { readonly tag?: TagKey | undefined }) => UnionType<V, TagKey>;
  readonly unionOf: (members: NonEmpty<UnionMemberInput>, opts?: UnionOpts) => FlattenedUnionType;
  readonly optional: <S extends AnyTypeDef>(schema: S) => OptionalType<S>;
  readonly ref: <T = unknown>(schema: string, opts?: AnnotationsInput) => TypeDef<T>;
};
```

Frozen namespace of schema builders returning frozen `TypeDef` objects (`OptionalType` for `t.optional`). Every builder except `t.optional` accepts `AnnotationsInput` fields (`description`, `examples`, `audience`, `guide`) in `opts`:

- `t.string(opts?)`: `StringOpts` (`brand`, `nonEmpty`, `maxLength`, `validator`, plus annotations).
- `t.number(opts?)`: `NumberOpts` (`brand`, `integer`, `min`, `max`, `exclusiveMin`, `exclusiveMax`, plus annotations).
- `t.int(opts?)`: `Omit<NumberOpts, "integer">`; sets `integer: true`.
- `t.boolean(opts?)`: `BooleanOpts` (`brand`, plus annotations).
- `t.literal(value, opts?)`: required primitive `value` (`string | number | boolean`) and optional `AnnotationsInput`.
- `t.enum(values, opts?)`: required non-empty tuple `values` of allowed strings and optional `AnnotationsInput`.
- `t.array(item, opts?)`: required element schema `item` (`AnyTypeDef`) and optional `ArrayOpts` (`nonEmpty`, plus annotations).
- `t.struct(fields, opts?)`: required `fields` map (`FieldSchemaMap`, accepting `AnyTypeDef` or `t.optional(...)`) and optional `StructGuideOpts<F>` (`validator`, `guide` as a [`guide`](spec-core.md#guide) or `(fields) => Guide`, plus `description`, `examples`, `audience`).
- `t.tagged(tagValue, fields, opts?)`: required discriminant string `tagValue`, required `fields` map, and optional `TaggedGuideOpts<F, TagKey>` (`tag` discriminant key defaulting to `"_tag"`, `validator`, `guide` as a [`guide`](spec-core.md#guide) or `(fields) => Guide`, plus `description`, `examples`, `audience`).
- `t.union(variants, opts?)`: required `variants` record mapping variant names to `FieldSchemaMap` or `StructType` values, and optional `UnionOpts` (`tag` discriminant key defaulting to `"_tag"`, plus annotations).
- `t.unionOf(members, opts?)`: required non-empty tuple `members` of tagged structs, unions, or contracts wrapping them (`UnionMemberInput`), and optional `UnionOpts` (`tag` defaulting to `"_tag"`, plus annotations). Throws `Error` on a tag-key mismatch or duplicate variant name.
- `t.optional(schema)`: required `schema` (`AnyTypeDef`) with no options argument; marks a struct or protocol field optional and returns `OptionalType<S>`.
- `t.ref(schema, opts?)`: required registered contract name `schema` (`string`) and optional `AnnotationsInput`.

Invalid constraints or unknown `t.ref` targets fail in [`compile`](spec-core.md#compile) with [`SpecCompileError`](spec-core.md#speccompileerror). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `contract`

```ts
import { contract, type AnyTypeDef, type Contract, type FieldSchemaMap, type StructContract, type StructGuideOpts } from "telar/spec";

contract satisfies {
  <const Name extends string, F extends FieldSchemaMap>(name: Name, fields: F, opts?: StructGuideOpts<F>): StructContract<Name, F>;
  <const Name extends string, S extends AnyTypeDef>(name: Name, schema: S): Contract<Name, S>;
};
```

Declares a named [contract](../learn/02-protocols-and-needs.md#contract) registered once in `TelarSpecV1.schemas` and referenced by name wherever reused. Passing a field map returns a frozen `StructContract` exposing `.fields` and `.field(key)`; passing a `TypeDef` returns a frozen `Contract`. Calling `.field(key)` with an unknown key throws `Error`; invalid names or conflicting definitions fail in [`compile`](spec-core.md#compile) with [`SpecCompileError`](spec-core.md#speccompileerror). See [Contract](../learn/02-protocols-and-needs.md#contract).

### `caseRef`

```ts
import { caseRef, type CaseRef, type TypeDef } from "telar/spec";

caseRef satisfies TypeDef<CaseRef>;
```

Prebuilt non-empty branded string schema (`brand: "CaseRef"`, `audience: "agent"`) referencing another [case](../learn/01-why-telar.md#case) by id, such as in [`casesEnded`](spec-core.md#casesended) or `predecessor` fields. Validates shape only and throws no errors. See [Ref](../learn/02-protocols-and-needs.md#ref).

## Case fields and value refs

### `fields`

```ts
import { fields, type FieldTable, type ProtocolFieldMap } from "telar/spec";

fields satisfies <M extends ProtocolFieldMap>(spec: M) => FieldTable<M>;
```

Declares a [protocol](../learn/01-why-telar.md#protocol)'s [case](../learn/01-why-telar.md#case) data map mixing regular, `t.optional(...)`, and [`engine`](#engine)-managed fields, returning a frozen `FieldTable<M>` of typed `FieldRef` handles. Field schema errors fail in [`compile`](spec-core.md#compile) with [`SpecCompileError`](spec-core.md#speccompileerror). See [Schema](../learn/02-protocols-and-needs.md#schema).

### `field`

```ts
import { field, type FieldRef } from "telar/spec";

field satisfies <T = unknown, const Name extends string = string>(name: Name) => FieldRef<Name, T>;
```

Creates a standalone frozen `FieldRef<Name, T>` (`{ $field: name }` when lowered) for step arguments, [`guide`](spec-core.md#guide) templates, [`set`](spec-core.md#set), or [`append`](spec-core.md#append) when a [`fields`](#fields) table is not in scope. Throws no errors directly. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `engine`

```ts
import {
  engine, type AnyFieldSchemaEntry, type AnyTypeDef, type EngineByFieldOpts,
  type EngineDigestOpts, type EngineFieldDef, type EngineFieldOpts, type FieldRef,
} from "telar/spec";

engine satisfies {
  <S extends AnyFieldSchemaEntry>(schema: S, opts?: EngineFieldOpts): EngineFieldDef<S>;
  readonly byField: <S extends AnyTypeDef>(schema: S, opts: EngineByFieldOpts) => EngineFieldDef<S>;
  readonly fromPredecessor: <S extends AnyTypeDef>(schema: S, sourceField: string | FieldRef) => EngineFieldDef<S>;
  readonly digestOf: <S extends AnyTypeDef>(schema: S, sourceField: string | FieldRef, opts?: EngineDigestOpts) => EngineFieldDef<S>;
};
```

Marks a [case](../learn/01-why-telar.md#case) field inside [`fields`](#fields) as engine-managed. [`compile`](spec-core.md#compile) always omits the field from the public `openData` schema so external callers cannot set it when opening a case. Omission from public `openData` by itself does not prohibit a parent effect ([`openChild`](spec-core.md#openchild), [`openOnMiss`](spec-core.md#openonmiss)) from supplying the field when opening a child case: child admission applies the parent-effect restriction only to fields that have an `engineManagedFields` policy, rejecting parent-supplied values unless `allowFromParentEffect: true` is set.

- `engine(schema, opts?)` omits the field from public `openData`. It attaches an `engineManagedFields` policy only when `opts.default` or `opts.allowFromParentEffect` is defined (defaulting `allowFromParentEffect` to `false` when only `default` is given); calling `engine(schema)` or `engine(schema, {})` attaches no policy and therefore does not prohibit a parent from supplying the field.
- `engine.byField(schema, { field, values, default })` attaches a policy deriving the initial value from another open-data field with a fallback `default` (`allowFromParentEffect: false`).
- `engine.fromPredecessor(schema, sourceField)` attaches a policy copying the initial value from the predecessor case's `sourceField` (`allowFromParentEffect: false`).
- `engine.digestOf(schema, sourceField, opts?)` attaches a policy computing a deterministic content digest of `sourceField`, with optional `allowFromParentEffect` (default `false`).

Returns a frozen `EngineFieldDef<S>`; throws no errors directly. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `fromAnswer`

```ts
import { fromAnswer, type AnswerRef } from "telar/spec";

fromAnswer satisfies <T = unknown>(name: string) => AnswerRef<T>;
```

Returns a frozen `AnswerRef<T>` referencing field `name` of the [answer](../learn/02-protocols-and-needs.md#answer) paying the current [step](../learn/01-why-telar.md#step) (`{ $answer: name }`), used in [`set`](spec-core.md#set), [`append`](spec-core.md#append), [`emit`](spec-core.md#emit), [`openChild`](spec-core.md#openchild), or [action](../learn/02-protocols-and-needs.md#action) arguments. Throws no errors directly. See [Effect](../learn/02-protocols-and-needs.md#effect).

### `seat`

```ts
import { seat, type SeatRef } from "telar/spec";

seat satisfies { readonly id: SeatRef; readonly role: SeatRef };
```

Frozen pair of `SeatRef` handles (`seat.id` -> `{ $seat: "id" }`, `seat.role` -> `{ $seat: "role" }`) reading the id or [role](../learn/02-protocols-and-needs.md#role) of the [seat](../learn/03-roles-seats-and-views.md#seat) that triggered the current [step](../learn/01-why-telar.md#step). Throws no errors. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `cause`

```ts
import { cause, type CauseRef } from "telar/spec";

cause satisfies { readonly fact: CauseRef };
```

Frozen handle (`cause.fact` -> `{ $cause: "fact" }`) reading the id of the [trail](../learn/01-why-telar.md#trail) fact that triggered the current [step](../learn/01-why-telar.md#step). Throws no errors. See [Trail](../learn/01-why-telar.md#trail).

### `currentCase`

```ts
import { currentCase, type CurrentCaseRef } from "telar/spec";

currentCase satisfies { readonly id: CurrentCaseRef };
```

Frozen handle (`currentCase.id` -> `{ $case: "id" }`) reading the id of the [case](../learn/01-why-telar.md#case) the current [step](../learn/01-why-telar.md#step) runs on, usable on manual and automatic steps, [check](../learn/02-protocols-and-needs.md#check) arguments, and [effects](../learn/02-protocols-and-needs.md#effect) without a causal seat. Throws no errors. See [Case](../learn/01-why-telar.md#case).

### `literal`

```ts
import { literal, type JsonValue, type LiteralRef } from "telar/spec";

literal satisfies <const T extends JsonValue>(value: T) => LiteralRef<T>;
```

Wraps a constant finite JSON `value` explicitly as `{ $literal: value }` in step [effect](../learn/02-protocols-and-needs.md#effect), [check](../learn/02-protocols-and-needs.md#check), or [`openOnMiss`](spec-core.md#openonmiss) argument maps, returning a frozen `LiteralRef<T>`. Non-finite numbers or non-JSON values throw `TypeError` in [`compile`](spec-core.md#compile). See [Effect](../learn/02-protocols-and-needs.md#effect).

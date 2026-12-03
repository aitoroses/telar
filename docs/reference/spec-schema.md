# Spec schema and values

The `telar/spec` schema and value-ref surface declares [schemas](../learn/02-protocols-and-needs.md#schema), named [contracts](../learn/02-protocols-and-needs.md#contract), [case](../learn/01-why-telar.md#case) data tables, and typed references used in [protocol](../learn/01-why-telar.md#protocol) [steps](../learn/01-why-telar.md#step). Core protocol and runtime builders live in [Spec core](spec-core.md).

## Schemas and contracts

### `t`

```ts
import { t, type FieldSchemaMap, type OptionalType, type StructType, type TypeDef } from "telar/spec";

const builders = [
  t.string, t.number, t.int, t.boolean, t.literal, t.enum,
  t.array, t.struct, t.tagged, t.union, t.unionOf, t.optional, t.ref,
] as const;
t.string satisfies (opts?: { readonly nonEmpty?: boolean; readonly maxLength?: number }) => TypeDef<string>;
t.int satisfies (opts?: { readonly min?: number; readonly max?: number }) => TypeDef<number>;
t.struct satisfies <F extends FieldSchemaMap>(fields: F) => StructType<F>;
t.optional satisfies <S extends TypeDef>(schema: S) => OptionalType<S>;
void builders;
```

Frozen namespace of schema builders (`string`, `number`, `int`, `boolean`, `literal`, `enum`, `array`, `struct`, `tagged`, `union`, `unionOf`, `optional`, `ref`). Each takes optional constraints and annotations (`description`, `examples`, `audience`, `guide`) and returns a frozen `TypeDef` (`OptionalType` for `t.optional`). `t.unionOf` throws `Error` on a tag-key mismatch or duplicate variant; invalid constraints fail in [`compile`](spec-core.md#compile) with [`SpecCompileError`](spec-core.md#speccompileerror). See [Schema](../learn/02-protocols-and-needs.md#schema).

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

Marks a [case](../learn/01-why-telar.md#case) field inside [`fields`](#fields) as engine-managed. [`compile`](spec-core.md#compile) always omits the field from the public `openData` schema so external callers cannot set it when opening a case, and records an `engineManagedFields` policy only when one is attached (when `opts` specifies `default` or `allowFromParentEffect`, or via `byField`, `fromPredecessor`, or `digestOf`; bare `engine(schema)` creates no policy). When a policy is present, a parent effect ([`openChild`](spec-core.md#openchild), [`openOnMiss`](spec-core.md#openonmiss)) may supply the field when opening a child only if `allowFromParentEffect: true` is set.

- `engine(schema, opts?)` omits the field from `openData`; passing `opts` (`default` and/or `allowFromParentEffect`, defaulting `allowFromParentEffect` to `false`) attaches an `engineManagedFields` policy.
- `engine.byField(schema, { field, values, default })` derives the initial value from another open-data field with a fallback `default` (`allowFromParentEffect: false`).
- `engine.fromPredecessor(schema, sourceField)` copies the initial value from the predecessor case's `sourceField` (`allowFromParentEffect: false`).
- `engine.digestOf(schema, sourceField, opts?)` computes a deterministic content digest of `sourceField`, with optional `allowFromParentEffect` (default `false`).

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

### `literal`

```ts
import { literal, type JsonValue, type LiteralRef } from "telar/spec";

literal satisfies <const T extends JsonValue>(value: T) => LiteralRef<T>;
```

Wraps a constant finite JSON `value` explicitly as `{ $literal: value }` in step [effect](../learn/02-protocols-and-needs.md#effect), [check](../learn/02-protocols-and-needs.md#check), or [`openOnMiss`](spec-core.md#openonmiss) argument maps, returning a frozen `LiteralRef<T>`. Non-finite numbers or non-JSON values throw `TypeError` in [`compile`](spec-core.md#compile). See [Effect](../learn/02-protocols-and-needs.md#effect).

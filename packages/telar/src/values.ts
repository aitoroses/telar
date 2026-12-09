import type {
  AnyFieldSchemaEntry,
  AnyTypeDef,
  Infer,
  OptionalType,
  TypedFieldHandle,
} from "./schema.js";
import type { ArgValue, EngineManagedFieldPolicy, JsonValue, Rec } from "./types.js";

declare const argRefBrand: unique symbol;
declare const fieldTableBrand: unique symbol;
const currentCaseRefBrand: unique symbol = Symbol("telar.currentCaseRef");

export type FieldRef<Name extends string = string, T = unknown> = TypedFieldHandle<Name, T>;

export interface AnswerRef<T = unknown> {
  readonly kind: "answer-ref";
  readonly name: string;
  readonly [argRefBrand]?: T;
}

export interface SeatRef {
  readonly kind: "seat-ref";
  readonly part: "id" | "role";
}

export interface CauseRef {
  readonly kind: "cause-ref";
  readonly part: "fact";
}

export interface CurrentCaseRef {
  readonly [currentCaseRefBrand]: true;
  readonly kind: "case-ref";
  readonly part: "id";
}

export interface LiteralRef<T extends JsonValue = JsonValue> {
  readonly kind: "literal-ref";
  readonly value: T;
}

export type AnyArgRef = FieldRef | AnswerRef | SeatRef | CauseRef | CurrentCaseRef | LiteralRef;

export type ArgInput<T = unknown> =
  | FieldRef<string, T>
  | FieldRef<string, T | undefined>
  | AnswerRef<T>
  | AnswerRef
  | SeatRef
  | CauseRef
  | CurrentCaseRef
  | LiteralRef
  | (NonNullable<T> extends JsonValue ? NonNullable<T> : never);

export type ArgMapInput<T extends Readonly<Record<string, unknown>>> = {
  readonly [K in keyof T]: ArgInput<T[K]>;
};

export type RecordInput<T> =
  | ArgInput<T>
  | (NonNullable<T> extends Readonly<Record<string, unknown>>
      ? { readonly [K in keyof NonNullable<T>]: ArgInput<NonNullable<T>[K]> }
      : never);

export function field<T = unknown, const Name extends string = string>(
  name: Name,
): FieldRef<Name, T> {
  return Object.freeze({ kind: "field", name });
}

export function fromAnswer<T = unknown>(name: string): AnswerRef<T> {
  return Object.freeze({ kind: "answer-ref", name });
}

export const seat: { readonly id: SeatRef; readonly role: SeatRef } = Object.freeze({
  id: Object.freeze({ kind: "seat-ref", part: "id" }),
  role: Object.freeze({ kind: "seat-ref", part: "role" }),
});

export const cause: { readonly fact: CauseRef } = Object.freeze({
  fact: Object.freeze({ kind: "cause-ref", part: "fact" }),
});

export const currentCase: { readonly id: CurrentCaseRef } = Object.freeze({
  id: Object.freeze({
    [currentCaseRefBrand]: true as const,
    kind: "case-ref" as const,
    part: "id" as const,
  }),
});

export function literal<const T extends JsonValue>(value: T): LiteralRef<T> {
  return Object.freeze({ kind: "literal-ref", value });
}

export interface EngineFieldDef<S extends AnyFieldSchemaEntry = AnyFieldSchemaEntry> {
  readonly kind: "engine-field";
  readonly schema: S;
  readonly policy?: EngineManagedFieldPolicy;
}

export type ProtocolFieldEntry = AnyFieldSchemaEntry | EngineFieldDef;
export type ProtocolFieldMap = Readonly<Record<string, ProtocolFieldEntry>>;

export interface EngineFieldOpts {
  readonly default?: JsonValue | undefined;
  readonly allowFromParentEffect?: boolean | undefined;
}

export interface EngineByFieldOpts {
  readonly field: string | FieldRef;
  readonly values: Rec<JsonValue>;
  readonly default: JsonValue;
}

export interface EngineDigestOpts {
  readonly allowFromParentEffect?: boolean | undefined;
}

function makeEngineField<S extends AnyFieldSchemaEntry>(
  schema: S,
  opts?: EngineFieldOpts,
): EngineFieldDef<S> {
  if (opts?.default === undefined && opts?.allowFromParentEffect === undefined) {
    return Object.freeze({ kind: "engine-field", schema });
  }
  const policy: EngineManagedFieldPolicy = {
    ...(opts.default !== undefined ? { default: opts.default } : {}),
    allowFromParentEffect: opts.allowFromParentEffect ?? false,
  };
  return Object.freeze({ kind: "engine-field", schema, policy });
}

export const engine: {
  <S extends AnyFieldSchemaEntry>(schema: S, opts?: EngineFieldOpts): EngineFieldDef<S>;
  readonly byField: <S extends AnyTypeDef>(schema: S, opts: EngineByFieldOpts) => EngineFieldDef<S>;
  readonly fromPredecessor: <S extends AnyTypeDef>(
    schema: S,
    sourceField: string | FieldRef,
  ) => EngineFieldDef<S>;
  readonly digestOf: <S extends AnyTypeDef>(
    schema: S,
    sourceField: string | FieldRef,
    opts?: EngineDigestOpts,
  ) => EngineFieldDef<S>;
} = Object.freeze(
  Object.assign(makeEngineField, {
    byField<S extends AnyTypeDef>(schema: S, opts: EngineByFieldOpts): EngineFieldDef<S> {
      const fieldName = typeof opts.field === "string" ? opts.field : opts.field.name;
      return Object.freeze({
        kind: "engine-field",
        schema,
        policy: {
          byField: { field: fieldName, values: opts.values },
          default: opts.default,
          allowFromParentEffect: false,
        },
      });
    },
    fromPredecessor<S extends AnyTypeDef>(
      schema: S,
      sourceField: string | FieldRef,
    ): EngineFieldDef<S> {
      const fieldName = typeof sourceField === "string" ? sourceField : sourceField.name;
      return Object.freeze({
        kind: "engine-field",
        schema,
        policy: {
          fromPredecessor: fieldName,
          allowFromParentEffect: false,
        },
      });
    },
    digestOf<S extends AnyTypeDef>(
      schema: S,
      sourceField: string | FieldRef,
      opts?: EngineDigestOpts,
    ): EngineFieldDef<S> {
      const fieldName = typeof sourceField === "string" ? sourceField : sourceField.name;
      return Object.freeze({
        kind: "engine-field",
        schema,
        policy: {
          digestOf: fieldName,
          ...(opts?.allowFromParentEffect !== undefined
            ? { allowFromParentEffect: opts.allowFromParentEffect }
            : {}),
        },
      });
    },
  }),
);

type InferEntry<E> =
  E extends EngineFieldDef<infer Inner>
    ? InferEntry<Inner>
    : E extends OptionalType<infer Inner>
      ? Infer<Inner> | undefined
      : Infer<E>;

export type FieldTable<M extends ProtocolFieldMap = ProtocolFieldMap> = {
  readonly [K in keyof M & string]: FieldRef<K, InferEntry<M[K]>>;
} & {
  readonly [fieldTableBrand]: M;
};

export interface InternalFieldTableMeta {
  readonly entries: ProtocolFieldMap;
}

const fieldTableRegistry = new WeakMap<object, InternalFieldTableMeta>();

export function fields<M extends ProtocolFieldMap>(spec: M): FieldTable<M>;
export function fields(spec: ProtocolFieldMap): Readonly<Record<string, FieldRef>>;
export function fields(spec: ProtocolFieldMap): Readonly<Record<string, FieldRef>> {
  const handles: Record<string, FieldRef> = {};
  for (const key of Object.keys(spec)) {
    handles[key] = Object.freeze({ kind: "field", name: key });
  }
  const frozen = Object.freeze(handles);
  fieldTableRegistry.set(frozen, { entries: spec });
  return frozen;
}

export function readFieldTableMeta(value: object): InternalFieldTableMeta | undefined {
  return fieldTableRegistry.get(value);
}

export function isArgRef(value: unknown): value is AnyArgRef {
  if (typeof value !== "object" || value === null || !("kind" in value)) {
    return false;
  }
  const kind: unknown = value.kind;
  if (kind === "case-ref") {
    return currentCaseRefBrand in value;
  }
  return (
    kind === "field" ||
    kind === "answer-ref" ||
    kind === "seat-ref" ||
    kind === "cause-ref" ||
    kind === "literal-ref"
  );
}

export function assertJsonValue(value: unknown, at: string): JsonValue {
  if (value === null || typeof value === "string" || typeof value === "boolean") {
    return value;
  }
  if (typeof value === "number") {
    if (!Number.isFinite(value)) {
      throw new TypeError(`${at}: non-finite number`);
    }
    return value;
  }
  if (Array.isArray(value)) {
    return value.map((item, idx) => assertJsonValue(item, `${at}[${String(idx)}]`));
  }
  if (typeof value === "object") {
    const out: Record<string, JsonValue> = {};
    for (const [k, v] of Object.entries(value)) {
      if (v === undefined) continue;
      out[k] = assertJsonValue(v, `${at}.${k}`);
    }
    return out;
  }
  throw new TypeError(`${at}: unsupported JSON literal of type ${typeof value}`);
}

export function liftArg(value: unknown, at: string): ArgValue {
  if (isArgRef(value)) {
    switch (value.kind) {
      case "field":
        return { $field: value.name };
      case "answer-ref":
        return { $answer: value.name };
      case "seat-ref":
        return { $seat: value.part };
      case "cause-ref":
        return { $cause: value.part };
      case "case-ref":
        return { $case: value.part };
      case "literal-ref":
        return { $literal: assertJsonValue(value.value, at) };
    }
  }
  return { $literal: assertJsonValue(value, at) };
}

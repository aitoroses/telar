import type { Guide } from "./guide.js";
import type { Audience, JsonValue, NonEmpty, SchemaAnnotations, TypeSchema } from "./types.js";

declare const brandSymbol: unique symbol;
declare const phantomType: unique symbol;
declare const variantSymbol: unique symbol;

export type Brand<T, B extends string> = T & { readonly [brandSymbol]: B };

export interface TypedFieldHandle<Name extends string = string, T = unknown> {
  readonly kind: "field";
  readonly name: Name;
  readonly [phantomType]?: T;
}

export interface AnnotationsInput {
  readonly description?: string | undefined;
  readonly examples?: readonly JsonValue[] | undefined;
  readonly audience?: Audience | undefined;
  readonly guide?: Guide | undefined;
}

export interface StringOpts<B extends string = never> extends AnnotationsInput {
  readonly brand?: B | undefined;
  readonly nonEmpty?: boolean | undefined;
  readonly maxLength?: number | undefined;
  readonly validator?: string | undefined;
}

export interface NumberOpts<B extends string = never> extends AnnotationsInput {
  readonly brand?: B | undefined;
  readonly integer?: boolean | undefined;
  readonly min?: number | undefined;
  readonly max?: number | undefined;
  readonly exclusiveMin?: number | undefined;
  readonly exclusiveMax?: number | undefined;
}

export interface BooleanOpts<B extends string = never> extends AnnotationsInput {
  readonly brand?: B | undefined;
}

export interface ArrayOpts<NE extends boolean = false> extends AnnotationsInput {
  readonly nonEmpty?: NE | undefined;
}

export interface StructOpts extends AnnotationsInput {
  readonly validator?: string | undefined;
}

export interface StructGuideOpts<F extends FieldSchemaMap> extends Omit<StructOpts, "guide"> {
  readonly guide?: Guide | ((fields: FieldHandlesOf<F>) => Guide) | undefined;
}

export interface TaggedOpts extends StructOpts {
  readonly tag?: string | undefined;
}

export interface TaggedGuideOpts<
  F extends FieldSchemaMap,
  TagKey extends string = "_tag",
> extends Omit<TaggedOpts, "guide" | "tag"> {
  readonly tag?: TagKey | undefined;
  readonly guide?: Guide | ((fields: FieldHandlesOf<F>) => Guide) | undefined;
}

export interface UnionOpts extends AnnotationsInput {
  readonly tag?: string | undefined;
}

export type SchemaNode =
  | { readonly tag: "primitive"; readonly wire: TypeSchema }
  | {
      readonly tag: "array";
      readonly item: AnyTypeDef;
      readonly nonEmpty?: boolean;
      readonly annotations: SchemaAnnotations;
    }
  | {
      readonly tag: "struct";
      readonly fields: Readonly<Record<string, AnyFieldSchemaEntry>>;
      readonly validator?: string;
      readonly annotations: SchemaAnnotations;
    }
  | {
      readonly tag: "tagged";
      readonly tagKey: string;
      readonly tagValue: string;
      readonly fields: Readonly<Record<string, AnyFieldSchemaEntry>>;
      readonly validator?: string;
      readonly annotations: SchemaAnnotations;
    }
  | {
      readonly tag: "union";
      readonly tagKey: string;
      readonly variants: Readonly<Record<string, AnyStructType>>;
      readonly annotations: SchemaAnnotations;
    };

export interface TypeDef<T = unknown> {
  readonly kind: "type";
  readonly node: SchemaNode;
  readonly [phantomType]?: T;
}

export interface OptionalType<S extends AnyTypeDef = AnyTypeDef> {
  readonly kind: "optional";
  readonly inner: S;
}

export type AnyTypeDef =
  | { readonly kind: "type"; readonly node: SchemaNode; readonly [phantomType]?: unknown }
  | AnyContract;

export interface AnyContract {
  readonly kind: "contract";
  readonly name: string;
  readonly schema: AnyTypeDef;
  readonly [phantomType]?: unknown;
  readonly [variantSymbol]?: unknown;
}

export type AnyFieldSchemaEntry = AnyTypeDef | OptionalType;
export type FieldSchemaMap = Readonly<Record<string, AnyFieldSchemaEntry>>;

type RequiredKeys<F extends FieldSchemaMap> = {
  readonly [K in keyof F]: F[K] extends OptionalType ? never : K;
}[keyof F];

type OptionalKeys<F extends FieldSchemaMap> = {
  readonly [K in keyof F]: F[K] extends OptionalType ? K : never;
}[keyof F];

type ValueOf<S> = S extends { readonly [phantomType]?: infer T } ? T : never;

export type Infer<S> =
  S extends OptionalType<infer Inner> ? ValueOf<Inner> | undefined : ValueOf<S>;

export type InferStruct<F extends FieldSchemaMap> = {
  readonly [K in RequiredKeys<F>]: ValueOf<F[K]>;
} & {
  readonly [K in OptionalKeys<F>]?: F[K] extends OptionalType<infer Inner> ? ValueOf<Inner> : never;
};

export interface StructType<F extends FieldSchemaMap = FieldSchemaMap> extends TypeDef<
  InferStruct<F>
> {
  readonly shapeKind: "struct";
  readonly fields: F;
}

export interface TaggedStructType<
  Tag extends string = string,
  F extends FieldSchemaMap = FieldSchemaMap,
  TagKey extends string = "_tag",
> extends TypeDef<InferStruct<F> & { readonly [K in TagKey]: Tag }> {
  readonly shapeKind: "tagged";
  readonly tagKey: TagKey;
  readonly tagValue: Tag;
  readonly fields: F;
}

type VariantMapToUnion<
  V extends Readonly<Record<string, FieldSchemaMap | AnyStructType>>,
  TagKey extends string,
> = {
  readonly [K in keyof V & string]: { readonly [TK in TagKey]: K } & (V[K] extends StructType<
    infer F
  >
    ? InferStruct<F>
    : V[K] extends FieldSchemaMap
      ? InferStruct<V[K]>
      : never);
}[keyof V & string];

export interface UnionType<
  V extends Readonly<Record<string, FieldSchemaMap | AnyStructType>> = Readonly<
    Record<string, FieldSchemaMap | AnyStructType>
  >,
  TagKey extends string = "_tag",
> extends TypeDef<VariantMapToUnion<V, TagKey>> {
  readonly shapeKind: "union";
  readonly tagKey: TagKey;
  readonly variants: Readonly<Record<string, AnyStructType>>;
  readonly [variantSymbol]?: keyof V & string;
}

export interface AnyStructType {
  readonly kind: "type";
  readonly shapeKind: "struct";
  readonly fields: FieldSchemaMap;
  readonly node: SchemaNode;
  readonly [phantomType]?: unknown;
}

export interface AnyTaggedStruct {
  readonly kind: "type";
  readonly shapeKind: "tagged";
  readonly tagKey: string;
  readonly tagValue: string;
  readonly fields: FieldSchemaMap;
  readonly node: SchemaNode;
  readonly [phantomType]?: unknown;
}

export interface AnyUnionType {
  readonly kind: "type";
  readonly shapeKind: "union";
  readonly tagKey: string;
  readonly variants: Readonly<Record<string, AnyStructType>>;
  readonly node: SchemaNode;
  readonly [phantomType]?: unknown;
  readonly [variantSymbol]?: unknown;
}

export type UnionMemberInput =
  | AnyTaggedStruct
  | AnyUnionType
  | Contract<string, AnyTaggedStruct, unknown, unknown>
  | Contract<string, AnyUnionType, unknown, unknown>;

type MemberVariants<M> =
  M extends Contract<string, AnyTaggedStruct, unknown, infer V>
    ? V & string
    : M extends Contract<string, AnyUnionType, unknown, infer V>
      ? V & string
      : M extends TaggedStructType<infer Tag, FieldSchemaMap, string>
        ? Tag
        : M extends { readonly [variantSymbol]?: infer V }
          ? V & string
          : never;

export interface FlattenedUnionType<
  Variants extends string = string,
  Value = unknown,
> extends TypeDef<Value> {
  readonly shapeKind: "union";
  readonly tagKey: string;
  readonly variants: Readonly<Record<string, AnyStructType>>;
  readonly [variantSymbol]?: Variants;
}

export type FieldHandlesOf<F extends FieldSchemaMap> = {
  readonly [K in keyof F & string]: TypedFieldHandle<
    K,
    F[K] extends OptionalType<infer Inner> ? ValueOf<Inner> | undefined : ValueOf<F[K]>
  >;
};

export interface Contract<
  Name extends string = string,
  S extends AnyTypeDef = AnyTypeDef,
  T = unknown,
  V = never,
> {
  readonly kind: "contract";
  readonly name: Name;
  readonly schema: S;
  readonly [phantomType]?: T;
  readonly [variantSymbol]?: V;
}

export interface StructContract<
  Name extends string = string,
  F extends FieldSchemaMap = FieldSchemaMap,
> extends Contract<Name, StructType<F>, InferStruct<F>> {
  readonly fields: FieldHandlesOf<F>;
  field<K extends keyof F & string>(name: K): FieldHandlesOf<F>[K];
}

export type AnyStructContract = StructContract;

export type VariantsOf<C> = C extends { readonly [variantSymbol]?: infer V } ? V & string : never;

export type StructFieldsOfContract<C> =
  C extends StructContract<string, infer F>
    ? F
    : C extends Contract<string, StructType<infer F>, unknown, unknown>
      ? F
      : never;

function pickAnnotations(opts?: AnnotationsInput): SchemaAnnotations {
  if (opts === undefined) return {};
  return {
    ...(opts.description !== undefined ? { description: opts.description } : {}),
    ...(opts.examples !== undefined ? { examples: opts.examples } : {}),
    ...(opts.audience !== undefined ? { audience: opts.audience } : {}),
    ...(opts.guide !== undefined ? { guide: opts.guide.template } : {}),
  };
}

function resolveStructOpts<F extends FieldSchemaMap>(
  fields: F,
  opts?: StructGuideOpts<F>,
): StructOpts | undefined {
  if (opts === undefined) return undefined;
  const g = opts.guide;
  const resolved = typeof g === "function" ? g(makeFieldHandles(fields)) : g;
  return {
    ...opts,
    ...(resolved !== undefined ? { guide: resolved } : { guide: undefined }),
  };
}

function isStructType(value: FieldSchemaMap | AnyStructType): value is AnyStructType {
  return (
    "kind" in value && value.kind === "type" && "shapeKind" in value && value.shapeKind === "struct"
  );
}

function isAnyTypeDef(value: FieldSchemaMap | AnyTypeDef): value is AnyTypeDef {
  return "kind" in value && (value.kind === "type" || value.kind === "contract");
}

function makeStructTypeFromAnnotations<F extends FieldSchemaMap>(
  fields: F,
  annotations: SchemaAnnotations,
  validator?: string,
): StructType<F> {
  const node: SchemaNode = {
    tag: "struct",
    fields,
    ...(validator !== undefined ? { validator } : {}),
    annotations,
  };
  return Object.freeze({ kind: "type", shapeKind: "struct", fields, node });
}

function makeStructType<F extends FieldSchemaMap>(
  fields: F,
  opts?: StructGuideOpts<F>,
): StructType<F> {
  const resolvedOpts = resolveStructOpts(fields, opts);
  const annotations = pickAnnotations(resolvedOpts);
  return makeStructTypeFromAnnotations(fields, annotations, resolvedOpts?.validator);
}

function makeFieldHandles<F extends FieldSchemaMap>(fields: F): FieldHandlesOf<F>;
function makeFieldHandles(fields: FieldSchemaMap): Readonly<Record<string, TypedFieldHandle>>;
function makeFieldHandles(fields: FieldSchemaMap): Readonly<Record<string, TypedFieldHandle>> {
  const handles: Record<string, TypedFieldHandle> = {};
  for (const key of Object.keys(fields)) {
    handles[key] = Object.freeze({ kind: "field", name: key });
  }
  return Object.freeze(handles);
}

function makeTagged<
  const Tag extends string,
  F extends FieldSchemaMap,
  const TagKey extends string = "_tag",
>(tagValue: Tag, fields: F, opts?: TaggedGuideOpts<F, TagKey>): TaggedStructType<Tag, F, TagKey>;
function makeTagged(
  tagValue: string,
  fields: FieldSchemaMap,
  opts?: TaggedGuideOpts<FieldSchemaMap, string>,
): AnyTaggedStruct {
  const tagKey = opts?.tag ?? "_tag";
  const resolvedOpts = resolveStructOpts(fields, opts);
  const node: SchemaNode = {
    tag: "tagged",
    tagKey,
    tagValue,
    fields,
    ...(resolvedOpts?.validator !== undefined ? { validator: resolvedOpts.validator } : {}),
    annotations: pickAnnotations(resolvedOpts),
  };
  return Object.freeze({ kind: "type", shapeKind: "tagged", tagKey, tagValue, fields, node });
}

function makeUnion<
  V extends Readonly<Record<string, FieldSchemaMap | AnyStructType>>,
  const TagKey extends string = "_tag",
>(variants: V, opts?: UnionOpts & { readonly tag?: TagKey | undefined }): UnionType<V, TagKey>;
function makeUnion(
  variants: Readonly<Record<string, FieldSchemaMap | AnyStructType>>,
  opts?: UnionOpts,
): AnyUnionType {
  const tagKey = opts?.tag ?? "_tag";
  const normalized: Record<string, AnyStructType> = {};
  for (const [key, variant] of Object.entries(variants)) {
    normalized[key] = isStructType(variant) ? variant : makeStructType(variant);
  }
  const frozenVariants = Object.freeze(normalized);
  const node: SchemaNode = {
    tag: "union",
    tagKey,
    variants: frozenVariants,
    annotations: pickAnnotations(opts),
  };
  return Object.freeze({
    kind: "type",
    shapeKind: "union",
    tagKey,
    variants: frozenVariants,
    node,
  });
}

function unwrapUnionMember(member: UnionMemberInput): {
  readonly tagKey: string;
  readonly entries: readonly (readonly [string, AnyStructType])[];
} {
  const target: AnyTaggedStruct | AnyUnionType =
    member.kind === "contract" ? member.schema : member;
  if (target.shapeKind === "tagged") {
    const node = target.node;
    const validator = node.tag === "tagged" ? node.validator : undefined;
    const annotations = node.tag === "tagged" ? node.annotations : {};
    const stripped = makeStructTypeFromAnnotations(target.fields, annotations, validator);
    return { tagKey: target.tagKey, entries: [[target.tagValue, stripped]] };
  }
  return {
    tagKey: target.tagKey,
    entries: Object.entries(target.variants),
  };
}

export const t: {
  readonly string: <const B extends string = never>(
    opts?: StringOpts<B>,
  ) => TypeDef<[B] extends [never] ? string : Brand<string, B>>;
  readonly number: <const B extends string = never>(
    opts?: NumberOpts<B>,
  ) => TypeDef<[B] extends [never] ? number : Brand<number, B>>;
  readonly int: <const B extends string = never>(
    opts?: Omit<NumberOpts<B>, "integer">,
  ) => TypeDef<[B] extends [never] ? number : Brand<number, B>>;
  readonly boolean: <const B extends string = never>(
    opts?: BooleanOpts<B>,
  ) => TypeDef<[B] extends [never] ? boolean : Brand<boolean, B>>;
  readonly literal: <const V extends string | number | boolean>(
    value: V,
    opts?: AnnotationsInput,
  ) => TypeDef<V>;
  readonly enum: <const V extends string>(
    values: NonEmpty<V>,
    opts?: AnnotationsInput,
  ) => TypeDef<V>;
  readonly array: <S extends AnyTypeDef, const NE extends boolean = false>(
    item: S,
    opts?: ArrayOpts<NE>,
  ) => TypeDef<NE extends true ? NonEmpty<Infer<S>> : readonly Infer<S>[]>;
  readonly struct: <F extends FieldSchemaMap>(
    fields: F,
    opts?: StructGuideOpts<F>,
  ) => StructType<F>;
  readonly tagged: <
    const Tag extends string,
    F extends FieldSchemaMap,
    const TagKey extends string = "_tag",
  >(
    tagValue: Tag,
    fields: F,
    opts?: TaggedGuideOpts<F, TagKey>,
  ) => TaggedStructType<Tag, F, TagKey>;
  readonly union: <
    V extends Readonly<Record<string, FieldSchemaMap | AnyStructType>>,
    const TagKey extends string = "_tag",
  >(
    variants: V,
    opts?: UnionOpts & { readonly tag?: TagKey | undefined },
  ) => UnionType<V, TagKey>;
  readonly unionOf: <const M extends NonEmpty<UnionMemberInput>>(
    members: M,
    opts?: UnionOpts,
  ) => FlattenedUnionType<MemberVariants<M[number]>, ValueOf<M[number]>>;
  readonly optional: <S extends AnyTypeDef>(schema: S) => OptionalType<S>;
  readonly ref: <T = unknown>(schema: string, opts?: AnnotationsInput) => TypeDef<T>;
} = Object.freeze({
  string<const B extends string = never>(
    opts?: StringOpts<B>,
  ): TypeDef<[B] extends [never] ? string : Brand<string, B>> {
    const wire: TypeSchema = {
      kind: "string",
      ...(opts?.brand !== undefined ? { brand: opts.brand } : {}),
      ...(opts?.nonEmpty !== undefined ? { nonEmpty: opts.nonEmpty } : {}),
      ...(opts?.maxLength !== undefined ? { maxLength: opts.maxLength } : {}),
      ...(opts?.validator !== undefined ? { validator: opts.validator } : {}),
      ...pickAnnotations(opts),
    };
    const node: SchemaNode = { tag: "primitive", wire };
    return Object.freeze({ kind: "type", node });
  },

  number<const B extends string = never>(
    opts?: NumberOpts<B>,
  ): TypeDef<[B] extends [never] ? number : Brand<number, B>> {
    const wire: TypeSchema = {
      kind: "number",
      ...(opts?.brand !== undefined ? { brand: opts.brand } : {}),
      ...(opts?.integer !== undefined ? { integer: opts.integer } : {}),
      ...(opts?.min !== undefined ? { min: opts.min } : {}),
      ...(opts?.max !== undefined ? { max: opts.max } : {}),
      ...(opts?.exclusiveMin !== undefined ? { exclusiveMin: opts.exclusiveMin } : {}),
      ...(opts?.exclusiveMax !== undefined ? { exclusiveMax: opts.exclusiveMax } : {}),
      ...pickAnnotations(opts),
    };
    const node: SchemaNode = { tag: "primitive", wire };
    return Object.freeze({ kind: "type", node });
  },

  int<const B extends string = never>(
    opts?: Omit<NumberOpts<B>, "integer">,
  ): TypeDef<[B] extends [never] ? number : Brand<number, B>> {
    return t.number({ ...opts, integer: true });
  },

  boolean<const B extends string = never>(
    opts?: BooleanOpts<B>,
  ): TypeDef<[B] extends [never] ? boolean : Brand<boolean, B>> {
    const wire: TypeSchema = {
      kind: "boolean",
      ...(opts?.brand !== undefined ? { brand: opts.brand } : {}),
      ...pickAnnotations(opts),
    };
    const node: SchemaNode = { tag: "primitive", wire };
    return Object.freeze({ kind: "type", node });
  },

  literal<const V extends string | number | boolean>(
    value: V,
    opts?: AnnotationsInput,
  ): TypeDef<V> {
    const wire: TypeSchema = { kind: "literal", value, ...pickAnnotations(opts) };
    const node: SchemaNode = { tag: "primitive", wire };
    return Object.freeze({ kind: "type", node });
  },

  enum<const V extends string>(values: NonEmpty<V>, opts?: AnnotationsInput): TypeDef<V> {
    const wire: TypeSchema = { kind: "enum", values: [...values], ...pickAnnotations(opts) };
    const node: SchemaNode = { tag: "primitive", wire };
    return Object.freeze({ kind: "type", node });
  },

  array<S extends AnyTypeDef, const NE extends boolean = false>(
    item: S,
    opts?: ArrayOpts<NE>,
  ): TypeDef<NE extends true ? NonEmpty<Infer<S>> : readonly Infer<S>[]> {
    const node: SchemaNode = {
      tag: "array",
      item,
      ...(opts?.nonEmpty !== undefined ? { nonEmpty: opts.nonEmpty } : {}),
      annotations: pickAnnotations(opts),
    };
    return Object.freeze({ kind: "type", node });
  },

  struct<F extends FieldSchemaMap>(fields: F, opts?: StructGuideOpts<F>): StructType<F> {
    return makeStructType(fields, opts);
  },

  tagged: makeTagged,

  union: makeUnion,

  unionOf<const M extends NonEmpty<UnionMemberInput>>(
    members: M,
    opts?: UnionOpts,
  ): FlattenedUnionType<MemberVariants<M[number]>, ValueOf<M[number]>> {
    const tagKey = opts?.tag ?? "_tag";
    const variants: Record<string, AnyStructType> = {};
    for (const member of members) {
      const unwrapped = unwrapUnionMember(member);
      if (unwrapped.tagKey !== tagKey) {
        throw new Error(
          `unionOf tag mismatch: expected ${JSON.stringify(tagKey)}, got ${JSON.stringify(unwrapped.tagKey)}`,
        );
      }
      for (const [k, v] of unwrapped.entries) {
        if (Object.hasOwn(variants, k)) {
          throw new Error(`Duplicate union variant ${JSON.stringify(k)}`);
        }
        variants[k] = v;
      }
    }
    const frozenVariants = Object.freeze(variants);
    const node: SchemaNode = {
      tag: "union",
      tagKey,
      variants: frozenVariants,
      annotations: pickAnnotations(opts),
    };
    return Object.freeze({
      kind: "type",
      shapeKind: "union",
      tagKey,
      variants: frozenVariants,
      node,
    });
  },

  optional<S extends AnyTypeDef>(schema: S): OptionalType<S> {
    return Object.freeze({ kind: "optional", inner: schema });
  },

  ref<T = unknown>(schema: string, opts?: AnnotationsInput): TypeDef<T> {
    const wire: TypeSchema = { kind: "ref", schema, ...pickAnnotations(opts) };
    const node: SchemaNode = { tag: "primitive", wire };
    return Object.freeze({ kind: "type", node });
  },
});

export type CaseRef = Brand<string, "CaseRef">;

export const caseRef: TypeDef<CaseRef> = t.string({
  nonEmpty: true,
  brand: "CaseRef",
  audience: "agent",
  description: "Id of another case",
});

type VariantOfTypeDef<S> =
  S extends TaggedStructType<infer Tag, FieldSchemaMap, string>
    ? Tag
    : S extends { readonly [variantSymbol]?: infer V }
      ? V
      : never;

export function contract<const Name extends string, F extends FieldSchemaMap>(
  name: Name,
  fields: F,
  opts?: StructGuideOpts<F>,
): StructContract<Name, F>;
export function contract<const Name extends string, S extends AnyTypeDef>(
  name: Name,
  schema: S,
): Contract<Name, S, ValueOf<S>, VariantOfTypeDef<S>>;
export function contract(
  name: string,
  shape: FieldSchemaMap | AnyTypeDef,
  opts?: StructGuideOpts<FieldSchemaMap>,
): AnyContract {
  if (isAnyTypeDef(shape)) {
    return Object.freeze({
      kind: "contract",
      name,
      schema: shape,
    });
  }
  const struct = makeStructType(shape, opts);
  const handles = makeFieldHandles(shape);
  return Object.freeze({
    kind: "contract",
    name,
    schema: struct,
    fields: handles,
    field: (key: string) => {
      const handle = handles[key];
      if (handle === undefined) {
        throw new Error(`Unknown field ${JSON.stringify(key)} on contract ${JSON.stringify(name)}`);
      }
      return handle;
    },
  });
}

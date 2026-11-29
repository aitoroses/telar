import type { Guide } from "./guide.js";
import type {
  AnyContract,
  AnyStructContract,
  FieldHandlesOf,
  FieldSchemaMap,
  Infer,
  OptionalType,
  StructContract,
} from "./schema.js";
import type { JsonValue, MessageFieldName, NonEmpty, Rec, ViewKind } from "./types.js";
import type { ArgInput, FieldRef, LiteralRef } from "./values.js";

export type SeatLabelsDef = Readonly<Record<string, NonEmpty<string>>>;
export type NoSeatLabels = { readonly [key: string]: never };

export interface Role<Name extends string = string, Labels extends SeatLabelsDef = SeatLabelsDef> {
  readonly kind: "role";
  readonly name: Name;
  readonly view: ViewKind;
  readonly includePredecessor?: boolean;
  readonly seatLabels?: Labels;
  readonly guide?: Guide;
}

export type AnyRole = Role;

export interface RoleViewOverride {
  readonly kind: "role-view";
  readonly role: AnyRole;
  readonly view: ViewKind;
  readonly includePredecessor?: boolean;
}

export interface DelegationInput {
  readonly role: AnyRole;
  readonly for: AnyRole;
}

export interface AuthClass<Name extends string = string> {
  readonly kind: "class";
  readonly name: Name;
  readonly authorized: NonEmpty<AnyRole>;
  readonly delegatedWhenAway?: readonly DelegationInput[];
  readonly requires: readonly AnyCheck[];
  readonly admitsImpossible: boolean;
  readonly guide?: Guide;
}

export type AnyAuthClass = AuthClass;

export type ArgsForContract<C extends AnyStructContract> =
  C extends StructContract<string, infer F>
    ? {
        readonly [K in keyof F as F[K] extends OptionalType ? never : K]: ArgInput<Infer<F[K]>>;
      } & {
        readonly [K in keyof F as F[K] extends OptionalType ? K : never]?: ArgInput<
          F[K] extends OptionalType<infer Inner> ? Infer<Inner> : never
        >;
      }
    : never;

export interface CheckNeedNode {
  readonly kind: "check-need";
  readonly check: AnyCheck;
  readonly args: Rec<unknown>;
}

export interface Check<
  Id extends string = string,
  In extends AnyStructContract = AnyStructContract,
> {
  readonly kind: "check";
  readonly id: Id;
  readonly input: In;
  readonly evaluator?: string;
  (args: ArgsForContract<In>): CheckNeedNode;
}

export type AnyCheck = Check;

export interface CallActionEffectNode {
  readonly kind: "call-action-effect";
  readonly action: AnyAction;
  readonly args: Rec<unknown>;
}

export interface Action<
  Id extends string = string,
  In extends AnyStructContract = AnyStructContract,
  Out extends AnyContract = AnyContract,
> {
  readonly kind: "action";
  readonly id: Id;
  readonly input: In;
  readonly output: Out;
  readonly class?: AnyAuthClass;
  readonly revert?: AnyAction;
  readonly release?: AnyAction;
  readonly reversible?: boolean;
  (args: ArgsForContract<In>): CallActionEffectNode;
}

export type AnyAction = Action;

export interface MessageArgRef {
  readonly kind: "message-arg";
  readonly field: MessageFieldName;
}

export type MissArgInput = MessageArgRef | LiteralRef | JsonValue;

export interface ProtocolTarget {
  readonly kind: "protocol" | "protocol-ref";
  readonly name: string;
}

export type MissActionDef =
  | { readonly kind: "redeliver" }
  | {
      readonly kind: "open-on-miss";
      readonly protocol: ProtocolTarget;
      readonly forRole: AnyRole;
      readonly data: Rec<MissArgInput>;
    };

export type AckDef =
  | { readonly kind: "none" }
  | { readonly kind: "read"; readonly within: number; readonly onMiss: NonEmpty<MissActionDef> }
  | {
      readonly kind: "answer";
      readonly shape: "ack" | AnyContract;
      readonly within: number;
      readonly onMiss: NonEmpty<MissActionDef>;
    };

export interface MessageKind<
  Name extends string = string,
  P extends AnyStructContract = AnyStructContract,
> {
  readonly kind: "message-kind";
  readonly name: Name;
  readonly payload: P;
  readonly template: Guide;
  readonly ack: AckDef;
}

export type AnyMessageKind = MessageKind;

export interface BoundByFieldInput {
  readonly field: string | FieldRef;
  readonly values: Rec<number>;
}

export interface BoundSpecInput {
  readonly max: number;
  readonly byField?: BoundByFieldInput | undefined;
  readonly onLimit: AnyRole;
}

export interface InlineBound {
  readonly kind: "inline-bound";
  readonly spec: BoundSpecInput;
}

export interface NamedBound<Name extends string = string> {
  readonly kind: "named-bound";
  readonly name: Name;
  readonly spec: BoundSpecInput;
}

export type AnyNamedBound = NamedBound;
export type StepBoundInput = InlineBound | AnyNamedBound;

export function role<const Name extends string, const Labels extends SeatLabelsDef = NoSeatLabels>(
  name: Name,
  def: {
    readonly view: ViewKind;
    readonly includePredecessor?: boolean | undefined;
    readonly seatLabels?: Labels | undefined;
    readonly guide?: Guide | undefined;
  },
): Role<Name, Labels> {
  return Object.freeze({
    kind: "role",
    name,
    view: def.view,
    ...(def.includePredecessor !== undefined ? { includePredecessor: def.includePredecessor } : {}),
    ...(def.seatLabels !== undefined ? { seatLabels: def.seatLabels } : {}),
    ...(def.guide !== undefined ? { guide: def.guide } : {}),
  });
}

export function roleView(
  target: AnyRole,
  view: ViewKind,
  opts?: { readonly includePredecessor?: boolean | undefined },
): RoleViewOverride {
  return Object.freeze({
    kind: "role-view",
    role: target,
    view,
    ...(opts?.includePredecessor !== undefined
      ? { includePredecessor: opts.includePredecessor }
      : {}),
  });
}

function freezeNonEmpty<T>(items: NonEmpty<T>): NonEmpty<T> {
  const [first, ...rest] = items;
  return Object.freeze([first, ...rest]);
}

export function defineClass<const Name extends string>(
  name: Name,
  def: {
    readonly authorized: NonEmpty<AnyRole>;
    readonly delegatedWhenAway?: readonly DelegationInput[] | undefined;
    readonly requires?: readonly AnyCheck[] | undefined;
    readonly admitsImpossible?: boolean | undefined;
    readonly guide?: Guide | undefined;
  },
): AuthClass<Name> {
  return Object.freeze({
    kind: "class",
    name,
    authorized: freezeNonEmpty(def.authorized),
    ...(def.delegatedWhenAway !== undefined
      ? { delegatedWhenAway: Object.freeze([...def.delegatedWhenAway]) }
      : {}),
    requires: Object.freeze([...(def.requires ?? [])]),
    admitsImpossible: def.admitsImpossible ?? false,
    ...(def.guide !== undefined ? { guide: def.guide } : {}),
  });
}

export function check<const Id extends string, In extends AnyStructContract>(
  id: Id,
  def: { readonly input: In; readonly evaluator?: string | undefined },
): Check<Id, In> {
  const fn = (args: ArgsForContract<In>): CheckNeedNode =>
    Object.freeze({ kind: "check-need", check: callable, args });
  const callable: Check<Id, In> = Object.freeze(
    Object.assign(fn, {
      kind: "check" as const,
      id,
      input: def.input,
      ...(def.evaluator !== undefined ? { evaluator: def.evaluator } : {}),
    }),
  );
  return callable;
}

export function action<
  const Id extends string,
  In extends AnyStructContract,
  Out extends AnyContract,
>(
  id: Id,
  def: {
    readonly input: In;
    readonly output: Out;
    readonly class?: AnyAuthClass | undefined;
    readonly revert?: AnyAction | undefined;
    readonly release?: AnyAction | undefined;
    readonly reversible?: boolean | undefined;
  },
): Action<Id, In, Out> {
  const fn = (args: ArgsForContract<In>): CallActionEffectNode =>
    Object.freeze({ kind: "call-action-effect", action: callable, args });
  const callable: Action<Id, In, Out> = Object.freeze(
    Object.assign(fn, {
      kind: "action" as const,
      id,
      input: def.input,
      output: def.output,
      ...(def.class !== undefined ? { class: def.class } : {}),
      ...(def.revert !== undefined ? { revert: def.revert } : {}),
      ...(def.release !== undefined ? { release: def.release } : {}),
      ...(def.reversible !== undefined ? { reversible: def.reversible } : {}),
    }),
  );
  return callable;
}

export const msg: {
  readonly id: MessageArgRef;
  readonly kind: MessageArgRef;
  readonly toRole: MessageArgRef;
  readonly case: MessageArgRef;
} = Object.freeze({
  id: Object.freeze({ kind: "message-arg", field: "id" }),
  kind: Object.freeze({ kind: "message-arg", field: "kind" }),
  toRole: Object.freeze({ kind: "message-arg", field: "toRole" }),
  case: Object.freeze({ kind: "message-arg", field: "case" }),
});

export function redeliver(): MissActionDef {
  return Object.freeze({ kind: "redeliver" });
}

export function openOnMiss(
  target: ProtocolTarget,
  opts: { readonly for: AnyRole; readonly data: Rec<MissArgInput> },
): MissActionDef {
  return Object.freeze({
    kind: "open-on-miss",
    protocol: target,
    forRole: opts.for,
    data: opts.data,
  });
}

export const ack: {
  readonly none: () => AckDef;
  readonly read: (opts: {
    readonly within: number;
    readonly onMiss: NonEmpty<MissActionDef>;
  }) => AckDef;
  readonly answer: (opts: {
    readonly shape: "ack" | AnyContract;
    readonly within: number;
    readonly onMiss: NonEmpty<MissActionDef>;
  }) => AckDef;
} = Object.freeze({
  none(): AckDef {
    return Object.freeze({ kind: "none" });
  },
  read(opts: { readonly within: number; readonly onMiss: NonEmpty<MissActionDef> }): AckDef {
    return Object.freeze({
      kind: "read",
      within: opts.within,
      onMiss: freezeNonEmpty(opts.onMiss),
    });
  },
  answer(opts: {
    readonly shape: "ack" | AnyContract;
    readonly within: number;
    readonly onMiss: NonEmpty<MissActionDef>;
  }): AckDef {
    return Object.freeze({
      kind: "answer",
      shape: opts.shape,
      within: opts.within,
      onMiss: freezeNonEmpty(opts.onMiss),
    });
  },
});

export function message<const Name extends string, F extends FieldSchemaMap>(
  name: Name,
  def: {
    readonly payload: StructContract<string, F>;
    readonly template: Guide | ((payload: FieldHandlesOf<F>) => Guide);
    readonly ack: AckDef;
  },
): MessageKind<Name, StructContract<string, F>> {
  const resolved =
    typeof def.template === "function" ? def.template(def.payload.fields) : def.template;
  return Object.freeze({
    kind: "message-kind",
    name,
    payload: def.payload,
    template: resolved,
    ack: def.ack,
  });
}

export function bound(def: BoundSpecInput): InlineBound;
export function bound<const Name extends string>(name: Name, def: BoundSpecInput): NamedBound<Name>;
export function bound(
  nameOrDef: string | BoundSpecInput,
  maybeDef?: BoundSpecInput,
): InlineBound | AnyNamedBound {
  if (typeof nameOrDef === "string") {
    if (maybeDef === undefined) {
      throw new Error(`bound(${JSON.stringify(nameOrDef)}) requires a bound definition`);
    }
    return Object.freeze({ kind: "named-bound", name: nameOrDef, spec: maybeDef });
  }
  return Object.freeze({ kind: "inline-bound", spec: nameOrDef });
}

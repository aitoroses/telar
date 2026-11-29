import type { Guide } from "./guide.js";
import type {
  AckDef,
  AnyAuthClass,
  AnyMessageKind,
  AnyRole,
  ArgsForContract,
  CallActionEffectNode,
  CheckNeedNode,
  MessageKind,
  ProtocolTarget,
  Role,
  RoleViewOverride,
  SeatLabelsDef,
  StepBoundInput,
} from "./pieces.js";
import type { AnyContract, AnyStructContract, FieldSchemaMap, VariantsOf } from "./schema.js";
import type { NonEmpty, Rec, RecordMode } from "./types.js";
import type { FieldRef, FieldTable, RecordInput } from "./values.js";

type LabelsOfRole<R> = R extends Role<string, infer L> ? L : never;

type LabelsOfRoles<R> = R extends readonly (infer Item)[] ? LabelsOfRole<Item> : LabelsOfRole<R>;

export type SeatLabelReq<L extends SeatLabelsDef> = {
  readonly [K in keyof L & string]: {
    readonly key: K;
    readonly values: NonEmpty<L[K][number]>;
  };
}[keyof L & string];

const THEN = "then" as const;

export interface ChildFilterInput {
  readonly childField: string | FieldRef;
  readonly parentField: string | FieldRef;
}

export type Need =
  | CheckNeedNode
  | {
      readonly kind: "answer-need";
      readonly roles: NonEmpty<AnyRole>;
      readonly shape: AnyContract;
      readonly variants?: NonEmpty<string>;
      readonly seatLabel?: { readonly key: string; readonly values: NonEmpty<string> };
    }
  | { readonly kind: "auth-need"; readonly cls: AnyAuthClass }
  | {
      readonly kind: "auth-from-field-need";
      readonly field: string;
      readonly allowed: NonEmpty<AnyAuthClass>;
    }
  | {
      readonly kind: "children-need";
      readonly protocol?: ProtocolTarget;
      readonly condition: "ended" | "state" | "ended-in";
      readonly state?: string;
      readonly where?: ChildFilterInput;
      readonly allowEmpty: boolean;
    }
  | {
      readonly kind: "message-need";
      readonly message: AnyMessageKind;
      readonly from: NonEmpty<AnyRole>;
    }
  | { readonly kind: "bound-reached-need"; readonly step: string }
  | { readonly kind: "any-need"; readonly of: readonly [Need, Need, ...Need[]] };

export type Effect =
  | CallActionEffectNode
  | {
      readonly kind: "record-data-effect";
      readonly mode: RecordMode;
      readonly targetField: string;
      readonly source: unknown;
    }
  | {
      readonly kind: "open-child-effect";
      readonly protocol: ProtocolTarget;
      readonly forRole: AnyRole;
      readonly seatScopeFrom?: string;
      readonly data: Rec<unknown>;
    }
  | {
      readonly kind: "emit-message-effect";
      readonly message: AnyMessageKind;
      readonly toRole: AnyRole;
      readonly payload?: Rec<unknown>;
    };

export interface Step<
  Name extends string = string,
  From extends string = string,
  To extends string = string,
> {
  readonly kind: "step";
  readonly name: Name;
  readonly from: From;
  readonly to: To;
  readonly needs: readonly Need[];
  readonly then: readonly Effect[];
  readonly bound?: StepBoundInput;
  readonly optional?: true;
  readonly guide?: Guide;
}

export type AnyStep = Step;

export interface ProtocolRef<
  Name extends string = string,
  S extends string = string,
  F extends string = S,
> {
  readonly kind: "protocol-ref";
  readonly name: Name;
  readonly states?: readonly S[];
  readonly final?: readonly F[];
}

export type AnyProtocolRef = ProtocolRef;

export interface ProtocolAckOverride {
  readonly message: AnyMessageKind;
  readonly ack: AckDef;
}

export type ProtocolDataInput = FieldTable | AnyContract | FieldSchemaMap;

export interface Protocol<
  Name extends string = string,
  S extends string = string,
  F extends string = S,
> {
  readonly kind: "protocol";
  readonly name: Name;
  readonly states: readonly [S, S, ...S[]];
  readonly start: S;
  readonly final: NonEmpty<F>;
  readonly data: ProtocolDataInput;
  readonly dataName?: string;
  readonly openDataName?: string;
  readonly predecessor?: {
    readonly field: string;
    readonly protocol?: ProtocolTarget;
  };
  readonly roleViews: readonly RoleViewOverride[];
  readonly children: readonly ProtocolTarget[];
  readonly acks: readonly ProtocolAckOverride[];
  readonly steps: NonEmpty<AnyStep>;
  readonly guide?: Guide;
}

export type AnyProtocol = Protocol;

function freezeNonEmpty<T>(items: NonEmpty<T>): NonEmpty<T> {
  const [first, ...rest] = items;
  return Object.freeze([first, ...rest]);
}

function isRoleList(roles: AnyRole | NonEmpty<AnyRole>): roles is NonEmpty<AnyRole> {
  return Array.isArray(roles);
}

function normalizeRoles(roles: AnyRole | NonEmpty<AnyRole>): NonEmpty<AnyRole> {
  if (isRoleList(roles)) {
    return freezeNonEmpty(roles);
  }
  return Object.freeze([roles]);
}

export interface AnswerNeedOpts<V extends string, L extends SeatLabelsDef> {
  readonly variants?: NonEmpty<V> | undefined;
  readonly seatLabel?: SeatLabelReq<L> | undefined;
}

function isVariantList<V extends string, L extends SeatLabelsDef>(
  value: NonEmpty<V> | AnswerNeedOpts<V, L>,
): value is NonEmpty<V> {
  return Array.isArray(value);
}

export function answer<R extends AnyRole | NonEmpty<AnyRole>, C extends AnyContract>(
  roles: R,
  shape: C,
  variantsOrOpts?: NonEmpty<VariantsOf<C>> | AnswerNeedOpts<VariantsOf<C>, LabelsOfRoles<R>>,
): Need {
  const roleList = normalizeRoles(roles);
  if (variantsOrOpts === undefined) {
    return Object.freeze({ kind: "answer-need", roles: roleList, shape });
  }
  if (isVariantList(variantsOrOpts)) {
    return Object.freeze({
      kind: "answer-need",
      roles: roleList,
      shape,
      variants: freezeNonEmpty<string>(variantsOrOpts),
    });
  }
  return Object.freeze({
    kind: "answer-need",
    roles: roleList,
    shape,
    ...(variantsOrOpts.variants !== undefined
      ? { variants: freezeNonEmpty<string>(variantsOrOpts.variants) }
      : {}),
    ...(variantsOrOpts.seatLabel !== undefined
      ? {
          seatLabel: Object.freeze({
            key: variantsOrOpts.seatLabel.key,
            values: freezeNonEmpty<string>(variantsOrOpts.seatLabel.values),
          }),
        }
      : {}),
  });
}

function makeAuthNeed(cls: AnyAuthClass): Need {
  return Object.freeze({ kind: "auth-need", cls });
}

export const authorize: {
  (cls: AnyAuthClass): Need;
  readonly fromField: (
    fieldRef: FieldRef<string, string | undefined>,
    allowed: NonEmpty<AnyAuthClass>,
  ) => Need;
} = Object.freeze(
  Object.assign(makeAuthNeed, {
    fromField(
      fieldRef: FieldRef<string, string | undefined>,
      allowed: NonEmpty<AnyAuthClass>,
    ): Need {
      return Object.freeze({
        kind: "auth-from-field-need",
        field: fieldRef.name,
        allowed: freezeNonEmpty(allowed),
      });
    },
  }),
);

export function childrenEnded(opts: {
  readonly protocol?: ProtocolTarget | undefined;
  readonly where?: ChildFilterInput | undefined;
  readonly allowEmpty: boolean;
}): Need {
  return Object.freeze({
    kind: "children-need",
    condition: "ended",
    allowEmpty: opts.allowEmpty,
    ...(opts.protocol !== undefined ? { protocol: opts.protocol } : {}),
    ...(opts.where !== undefined ? { where: opts.where } : {}),
  });
}

export function childrenIn<S extends string>(
  target: Protocol<string, S, string> | ProtocolRef<string, S, string>,
  state: NoInfer<S>,
  opts: { readonly where?: ChildFilterInput | undefined; readonly allowEmpty: boolean },
): Need {
  return Object.freeze({
    kind: "children-need",
    protocol: target,
    condition: "state",
    state,
    allowEmpty: opts.allowEmpty,
    ...(opts.where !== undefined ? { where: opts.where } : {}),
  });
}

export function childrenEndedIn<F extends string>(
  target: Protocol<string, string, F> | ProtocolRef<string, string, F>,
  state: NoInfer<F>,
  opts: { readonly where?: ChildFilterInput | undefined; readonly allowEmpty: boolean },
): Need {
  return Object.freeze({
    kind: "children-need",
    protocol: target,
    condition: "ended-in",
    state,
    allowEmpty: opts.allowEmpty,
    ...(opts.where !== undefined ? { where: opts.where } : {}),
  });
}

export function received(
  msgKind: AnyMessageKind,
  opts: { readonly from: AnyRole | NonEmpty<AnyRole> },
): Need {
  return Object.freeze({
    kind: "message-need",
    message: msgKind,
    from: normalizeRoles(opts.from),
  });
}

export function boundReached(stepName: string): Need {
  return Object.freeze({ kind: "bound-reached-need", step: stepName });
}

export function anyOf(first: Need, second: Need, ...rest: readonly Need[]): Need {
  const of: readonly [Need, Need, ...Need[]] = Object.freeze([first, second, ...rest]);
  return Object.freeze({ kind: "any-need", of });
}

export function set<T>(target: FieldRef<string, T>, value: RecordInput<T>): Effect {
  return Object.freeze({
    kind: "record-data-effect",
    mode: "set",
    targetField: target.name,
    source: value,
  });
}

export function append<E>(target: FieldRef<string, readonly E[]>, item: RecordInput<E>): Effect {
  return Object.freeze({
    kind: "record-data-effect",
    mode: "append",
    targetField: target.name,
    source: item,
  });
}

export function openChild(
  target: ProtocolTarget,
  opts: {
    readonly for: AnyRole;
    readonly seatScopeFrom?: string | FieldRef | undefined;
    readonly data: Rec<unknown>;
  },
): Effect {
  const scopeField =
    opts.seatScopeFrom === undefined
      ? undefined
      : typeof opts.seatScopeFrom === "string"
        ? opts.seatScopeFrom
        : opts.seatScopeFrom.name;
  return Object.freeze({
    kind: "open-child-effect",
    protocol: target,
    forRole: opts.for,
    ...(scopeField !== undefined ? { seatScopeFrom: scopeField } : {}),
    data: opts.data,
  });
}

export function emit<P extends AnyStructContract>(
  msgKind: MessageKind<string, P>,
  opts: { readonly to: AnyRole; readonly payload?: ArgsForContract<P> | undefined },
): Effect {
  return Object.freeze({
    kind: "emit-message-effect",
    message: msgKind,
    toRole: opts.to,
    ...(opts.payload !== undefined ? { payload: opts.payload } : {}),
  });
}

export function step<const Name extends string, const From extends string, const To extends string>(
  name: Name,
  def: {
    readonly from: From;
    readonly to: To;
    readonly needs?: readonly Need[] | undefined;
    readonly then?: readonly Effect[] | undefined;
    readonly bound?: StepBoundInput | undefined;
    readonly optional?: true | undefined;
    readonly guide?: Guide | undefined;
  },
): Step<Name, From, To> {
  return Object.freeze({
    kind: "step",
    name,
    from: def.from,
    to: def.to,
    needs: Object.freeze([...(def.needs ?? [])]),
    [THEN]: Object.freeze([...(def.then ?? [])]),
    ...(def.bound !== undefined ? { bound: def.bound } : {}),
    ...(def.optional !== undefined ? { optional: def.optional } : {}),
    ...(def.guide !== undefined ? { guide: def.guide } : {}),
  });
}

export function protocolRef<
  const Name extends string,
  const S extends string = string,
  const F extends NoInfer<S> = S,
>(
  name: Name,
  def?: { readonly states?: readonly S[] | undefined; readonly final?: readonly F[] | undefined },
): ProtocolRef<Name, S, F> {
  return Object.freeze({
    kind: "protocol-ref",
    name,
    ...(def?.states !== undefined ? { states: Object.freeze([...def.states]) } : {}),
    ...(def?.final !== undefined ? { final: Object.freeze([...def.final]) } : {}),
  });
}

export function protocol<
  const Name extends string,
  const S extends string,
  const F extends NoInfer<S>,
>(
  name: Name,
  def: {
    readonly states: readonly [S, S, ...S[]];
    readonly start: NoInfer<S>;
    readonly final: NonEmpty<F>;
    readonly data: ProtocolDataInput;
    readonly dataName?: string | undefined;
    readonly openDataName?: string | undefined;
    readonly predecessor?:
      | {
          readonly field: FieldRef<string, string | undefined>;
          readonly protocol?: ProtocolTarget | undefined;
        }
      | undefined;
    readonly roleViews?: readonly RoleViewOverride[] | undefined;
    readonly children?: readonly ProtocolTarget[] | undefined;
    readonly acks?: readonly ProtocolAckOverride[] | undefined;
    readonly steps: NonEmpty<Step<string, NoInfer<S>, NoInfer<S>>>;
    readonly guide?: Guide | undefined;
  },
): Protocol<Name, S, F> {
  const [s0, s1, ...sRest] = def.states;
  const states: readonly [S, S, ...S[]] = Object.freeze([s0, s1, ...sRest]);
  return Object.freeze({
    kind: "protocol",
    name,
    states,
    start: def.start,
    final: freezeNonEmpty(def.final),
    data: def.data,
    ...(def.dataName !== undefined ? { dataName: def.dataName } : {}),
    ...(def.openDataName !== undefined ? { openDataName: def.openDataName } : {}),
    ...(def.predecessor !== undefined
      ? {
          predecessor: Object.freeze({
            field: def.predecessor.field.name,
            ...(def.predecessor.protocol !== undefined
              ? { protocol: def.predecessor.protocol }
              : {}),
          }),
        }
      : {}),
    roleViews: Object.freeze([...(def.roleViews ?? [])]),
    children: Object.freeze([...(def.children ?? [])]),
    acks: Object.freeze([...(def.acks ?? [])]),
    steps: freezeNonEmpty<AnyStep>(def.steps),
    ...(def.guide !== undefined ? { guide: def.guide } : {}),
  });
}

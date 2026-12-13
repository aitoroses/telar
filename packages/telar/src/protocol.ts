import type { Guide } from "./guide.js";
import type {
  AckDef,
  AnyAuthClass,
  AnyMessageKind,
  AnyRole,
  ArgsForContract,
  CallActionEffectNode,
  CheckNeedNode,
  DisplaySectionInput,
  MessageKind,
  ProtocolTarget,
  Role,
  RoleBriefOverride,
  RoleViewOverride,
  SeatLabelsDef,
  StepBoundInput,
} from "./pieces.js";
import type {
  AnyContract,
  AnyStructContract,
  Brand,
  CaseRef,
  FieldHandlesOf,
  FieldSchemaMap,
  Infer,
  OptionalType,
  StructContract,
  StructFieldsOfContract,
  VariantsOf,
} from "./schema.js";
import type { BriefPiece, NonEmpty, Rec, RecordMode } from "./types.js";
import type { UpcasterId } from "./upcaster.js";
import {
  readFieldTableMeta,
  type ArgInput,
  type FieldRef,
  type FieldTable,
  type RecordInput,
} from "./values.js";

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
      readonly guide?: string;
    }
  | { readonly kind: "auth-need"; readonly cls: AnyAuthClass; readonly guide?: string }
  | {
      readonly kind: "auth-from-field-need";
      readonly field: string;
      readonly allowed: NonEmpty<AnyAuthClass>;
      readonly guide?: string;
    }
  | {
      readonly kind: "children-need";
      readonly protocol?: ProtocolTarget;
      readonly condition: "ended" | "state" | "ended-in" | "any-ended-in";
      readonly state?: string;
      readonly states?: readonly string[];
      readonly where?: ChildFilterInput;
      readonly allowEmpty: boolean;
      readonly replacements?: string;
      readonly guide?: string;
    }
  | {
      readonly kind: "message-need";
      readonly message: AnyMessageKind;
      readonly from: NonEmpty<AnyRole>;
      readonly guide?: string;
    }
  | { readonly kind: "bound-reached-need"; readonly step: string; readonly guide?: string }
  | { readonly kind: "cases-ended-need"; readonly field: string; readonly guide?: string }
  | {
      readonly kind: "parent-need";
      readonly parentField: string;
      readonly op: "eq" | "ne";
      readonly childField: string;
      readonly guide?: string;
    }
  | { readonly kind: "slot-need"; readonly slot: string; readonly guide?: string }
  | {
      readonly kind: "any-need";
      readonly of: readonly [Need, Need, ...Need[]];
      readonly guide?: string;
    };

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
      readonly under?: ProtocolTarget;
      readonly forRole: AnyRole;
      readonly seatScopeFrom?: string;
      readonly data: Rec<unknown>;
    }
  | {
      readonly kind: "emit-message-effect";
      readonly message: AnyMessageKind;
      readonly toRole: AnyRole;
      readonly payload?: Rec<unknown>;
    }
  | {
      readonly kind: "cancel-children-effect";
      readonly reason: ArgInput<string>;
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
  readonly order?: string;
  readonly optional?: true;
  readonly guide?: string;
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
  readonly standing?: readonly S[];
}

export type AnyProtocolRef = ProtocolRef;

export interface ProtocolAckOverride {
  readonly message: AnyMessageKind;
  readonly ack: AckDef;
}

export interface ProtocolWithdraw<S extends string = string> {
  readonly roles: NonEmpty<AnyRole>;
  readonly states?: NonEmpty<S>;
  readonly then: readonly Effect[];
  readonly guide?: string;
}

export type ProtocolDataInput = FieldTable | AnyContract | FieldSchemaMap;

export type FieldHandlesOfProtocolData<D extends ProtocolDataInput> =
  D extends FieldTable<infer M>
    ? FieldTable<M>
    : D extends StructContract<string, infer F>
      ? FieldHandlesOf<F>
      : D extends FieldSchemaMap
        ? FieldHandlesOf<D>
        : Readonly<Record<string, never>>;

type IsBindingValue<T> = unknown extends T
  ? true
  : [T] extends [string]
    ? string extends T
      ? true
      : [T] extends [Brand<string, string>]
        ? true
        : false
    : false;

type RequiredStringFields<F extends FieldSchemaMap> = {
  readonly [K in keyof F & string]-?: F[K] extends OptionalType
    ? never
    : IsBindingValue<Infer<F[K]>> extends true
      ? K
      : never;
}[keyof F & string];

type BindingFieldOfStruct<F> = [F] extends [never]
  ? string
  : F extends FieldSchemaMap
    ? RequiredStringFields<F>
    : string;

type BindingFieldOfData<D> =
  D extends FieldTable<infer _M>
    ? string
    : D extends AnyContract
      ? BindingFieldOfStruct<StructFieldsOfContract<D>>
      : D extends FieldSchemaMap
        ? RequiredStringFields<D>
        : string;

export type BindingFieldOf<P extends AnyProtocol> = BindingFieldOfData<P["data"]>;

export interface ProtocolDisplay {
  readonly title?: string;
  readonly prompt?: string;
  readonly link?: string;
  readonly fields?: readonly string[];
  readonly sections?: readonly DisplaySectionInput[];
}

export interface Protocol<
  Name extends string = string,
  S extends string = string,
  F extends string = S,
  D extends ProtocolDataInput = ProtocolDataInput,
> {
  readonly kind: "protocol";
  readonly name: Name;
  readonly states: readonly [S, S, ...S[]];
  readonly start: S;
  readonly final: NonEmpty<F>;
  readonly standing?: readonly S[];
  readonly orderBy?: string;
  readonly slots?: Rec<NonEmpty<S>>;
  readonly data: D;
  readonly dataName?: string;
  readonly openDataName?: string;
  readonly predecessor?: {
    readonly field: string;
    readonly protocol?: ProtocolTarget;
  };
  readonly roleViews: readonly RoleViewOverride[];
  readonly brief?: readonly BriefPiece[];
  readonly roleBriefs: readonly RoleBriefOverride[];
  readonly display?: ProtocolDisplay;
  readonly guide?: string;
  readonly children: readonly ProtocolTarget[];
  readonly acks: readonly ProtocolAckOverride[];
  readonly upcaster?: UpcasterId;
  readonly steps: NonEmpty<AnyStep>;
  readonly withdraw?: ProtocolWithdraw<S>;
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
  readonly guide?: Guide | undefined;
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
    ...(variantsOrOpts.guide !== undefined ? { guide: variantsOrOpts.guide.template } : {}),
  });
}

function makeAuthNeed(cls: AnyAuthClass, opts?: { readonly guide?: Guide | undefined }): Need {
  return Object.freeze({
    kind: "auth-need",
    cls,
    ...(opts?.guide !== undefined ? { guide: opts.guide.template } : {}),
  });
}

export const authorize: {
  (cls: AnyAuthClass, opts?: { readonly guide?: Guide | undefined }): Need;
  readonly fromField: (
    fieldRef: FieldRef<string, string | undefined>,
    allowed: NonEmpty<AnyAuthClass>,
    opts?: { readonly guide?: Guide | undefined },
  ) => Need;
} = Object.freeze(
  Object.assign(makeAuthNeed, {
    fromField(
      fieldRef: FieldRef<string, string | undefined>,
      allowed: NonEmpty<AnyAuthClass>,
      opts?: { readonly guide?: Guide | undefined },
    ): Need {
      return Object.freeze({
        kind: "auth-from-field-need",
        field: fieldRef.name,
        allowed: freezeNonEmpty(allowed),
        ...(opts?.guide !== undefined ? { guide: opts.guide.template } : {}),
      });
    },
  }),
);

export function childrenEnded(opts: {
  readonly protocol?: ProtocolTarget | undefined;
  readonly where?: ChildFilterInput | undefined;
  readonly allowEmpty: boolean;
  readonly guide?: Guide | undefined;
}): Need {
  return Object.freeze({
    kind: "children-need",
    condition: "ended",
    allowEmpty: opts.allowEmpty,
    ...(opts.protocol !== undefined ? { protocol: opts.protocol } : {}),
    ...(opts.where !== undefined ? { where: opts.where } : {}),
    ...(opts.guide !== undefined ? { guide: opts.guide.template } : {}),
  });
}

export function childrenIn<S extends string>(
  target: Protocol<string, S, string> | ProtocolRef<string, S, string>,
  state: NoInfer<S>,
  opts: {
    readonly where?: ChildFilterInput | undefined;
    readonly allowEmpty: boolean;
    readonly guide?: Guide | undefined;
  },
): Need {
  return Object.freeze({
    kind: "children-need",
    protocol: target,
    condition: "state",
    state,
    allowEmpty: opts.allowEmpty,
    ...(opts.where !== undefined ? { where: opts.where } : {}),
    ...(opts.guide !== undefined ? { guide: opts.guide.template } : {}),
  });
}

export function childrenEndedIn<F extends string>(
  target: Protocol<string, string, F> | ProtocolRef<string, string, F>,
  state: NoInfer<F> | NonEmpty<NoInfer<F>>,
  opts: {
    readonly where?: ChildFilterInput | undefined;
    readonly allowEmpty: boolean;
    readonly replacements?:
      | FieldRef<string, readonly { readonly part: CaseRef; readonly by: CaseRef }[] | undefined>
      | undefined;
    readonly guide?: Guide | undefined;
  },
): Need {
  return Object.freeze({
    kind: "children-need",
    protocol: target,
    condition: "ended-in",
    ...(typeof state === "string" ? { state } : { states: Object.freeze([...state]) }),
    allowEmpty: opts.allowEmpty,
    ...(opts.where !== undefined ? { where: opts.where } : {}),
    ...(opts.replacements !== undefined ? { replacements: opts.replacements.name } : {}),
    ...(opts.guide !== undefined ? { guide: opts.guide.template } : {}),
  });
}

export function anyChildEndedIn<F extends string>(
  target: Protocol<string, string, F> | ProtocolRef<string, string, F>,
  state: NoInfer<F> | NonEmpty<NoInfer<F>>,
  opts?: {
    readonly where?: ChildFilterInput | undefined;
    readonly allowEmpty?: false | undefined;
    readonly guide?: Guide | undefined;
  },
): Need {
  return Object.freeze({
    kind: "children-need",
    protocol: target,
    condition: "any-ended-in",
    ...(typeof state === "string" ? { state } : { states: Object.freeze([...state]) }),
    allowEmpty: opts?.allowEmpty ?? false,
    ...(opts?.where !== undefined ? { where: opts.where } : {}),
    ...(opts?.guide !== undefined ? { guide: opts.guide.template } : {}),
  });
}

export function casesEnded(opts: {
  readonly field: FieldRef<string, readonly CaseRef[] | undefined>;
  readonly guide?: Guide | undefined;
}): Need {
  return Object.freeze({
    kind: "cases-ended-need",
    field: opts.field.name,
    ...(opts.guide !== undefined ? { guide: opts.guide.template } : {}),
  });
}

const fieldRefName = (field: string | FieldRef): string =>
  typeof field === "string" ? field : field.name;

export function parentField(opts: {
  readonly parentField: string | FieldRef;
  readonly op: "eq" | "ne";
  readonly childField: string | FieldRef;
  readonly guide?: Guide | undefined;
}): Need {
  return Object.freeze({
    kind: "parent-need",
    parentField: fieldRefName(opts.parentField),
    op: opts.op,
    childField: fieldRefName(opts.childField),
    ...(opts.guide !== undefined ? { guide: opts.guide.template } : {}),
  });
}

export function received(
  msgKind: AnyMessageKind,
  opts: { readonly from: AnyRole | NonEmpty<AnyRole>; readonly guide?: Guide | undefined },
): Need {
  return Object.freeze({
    kind: "message-need",
    message: msgKind,
    from: normalizeRoles(opts.from),
    ...(opts.guide !== undefined ? { guide: opts.guide.template } : {}),
  });
}

export function boundReached(
  stepName: string,
  opts?: { readonly guide?: Guide | undefined },
): Need {
  return Object.freeze({
    kind: "bound-reached-need",
    step: stepName,
    ...(opts?.guide !== undefined ? { guide: opts.guide.template } : {}),
  });
}

export function slot(name: string, opts?: { readonly guide?: Guide | undefined }): Need {
  return Object.freeze({
    kind: "slot-need",
    slot: name,
    ...(opts?.guide !== undefined ? { guide: opts.guide.template } : {}),
  });
}

export function anyOf(first: Need, second: Need, ...rest: readonly Need[]): Need {
  const of: readonly [Need, Need, ...Need[]] = Object.freeze([first, second, ...rest]);
  return Object.freeze({ kind: "any-need", of });
}

export function checkFailed(need: CheckNeedNode): CheckNeedNode {
  return Object.freeze({ ...need, expect: false });
}

export function withGuide(need: Need, g: Guide): Need {
  return Object.freeze({ ...need, guide: g.template });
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
    readonly under?: ProtocolTarget | undefined;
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
    ...(opts.under !== undefined ? { under: opts.under } : {}),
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

export function cancelChildren(opts: { readonly reason: ArgInput<string> }): Effect {
  return Object.freeze({
    kind: "cancel-children-effect",
    reason: opts.reason,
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
    readonly order?: string | undefined;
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
    ...(def.order !== undefined ? { order: def.order } : {}),
    ...(def.optional !== undefined ? { optional: def.optional } : {}),
    ...(def.guide !== undefined ? { guide: def.guide.template } : {}),
  });
}

export function protocolRef<
  const Name extends string,
  const S extends string = string,
  const F extends NoInfer<S> = S,
>(
  name: Name,
  def?: {
    readonly states?: readonly S[] | undefined;
    readonly final?: readonly F[] | undefined;
    readonly standing?: readonly S[] | undefined;
  },
): ProtocolRef<Name, S, F> {
  return Object.freeze({
    kind: "protocol-ref",
    name,
    ...(def?.states !== undefined ? { states: Object.freeze([...def.states]) } : {}),
    ...(def?.final !== undefined ? { final: Object.freeze([...def.final]) } : {}),
    ...(def?.standing !== undefined ? { standing: Object.freeze([...def.standing]) } : {}),
  });
}

function isStructContract(data: ProtocolDataInput): data is AnyStructContract {
  return "kind" in data && data.kind === "contract" && "fields" in data;
}

function protocolFieldHandles<D extends ProtocolDataInput>(data: D): FieldHandlesOfProtocolData<D>;
function protocolFieldHandles(data: ProtocolDataInput): Readonly<Record<string, FieldRef>>;
function protocolFieldHandles(data: ProtocolDataInput): Readonly<Record<string, FieldRef>> {
  const meta = readFieldTableMeta(data);
  if (meta !== undefined) {
    const handles: Record<string, FieldRef> = {};
    for (const key of Object.keys(meta.entries)) {
      handles[key] = Object.freeze({ kind: "field", name: key });
    }
    return Object.freeze(handles);
  }
  if (isStructContract(data)) {
    return data.fields;
  }
  const handles: Record<string, FieldRef> = {};
  for (const key of Object.keys(data)) {
    handles[key] = Object.freeze({ kind: "field", name: key });
  }
  return Object.freeze(handles);
}

export function protocol<
  const Name extends string,
  const S extends string,
  const F extends NoInfer<S>,
  D extends ProtocolDataInput = ProtocolDataInput,
>(
  name: Name,
  def: {
    readonly states: readonly [S, S, ...S[]];
    readonly start: NoInfer<S>;
    readonly final: NonEmpty<F>;
    readonly standing?: readonly NoInfer<S>[] | undefined;
    readonly orderBy?: string | undefined;
    readonly slots?: Rec<NonEmpty<NoInfer<S>>> | undefined;
    readonly data: D;
    readonly dataName?: string | undefined;
    readonly openDataName?: string | undefined;
    readonly predecessor?:
      | {
          readonly field: FieldRef<string, string | undefined>;
          readonly protocol?: ProtocolTarget | undefined;
        }
      | undefined;
    readonly roleViews?: readonly RoleViewOverride[] | undefined;
    readonly brief?: readonly BriefPiece[] | undefined;
    readonly roleBriefs?: readonly RoleBriefOverride[] | undefined;
    readonly display?:
      | {
          readonly title?: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide) | undefined;
          readonly prompt?: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide) | undefined;
          readonly link?: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide) | undefined;
          readonly fields?: readonly (string | FieldRef)[] | undefined;
          readonly sections?: readonly DisplaySectionInput[] | undefined;
        }
      | undefined;
    readonly guide?: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide) | undefined;
    readonly children?: readonly ProtocolTarget[] | undefined;
    readonly acks?: readonly ProtocolAckOverride[] | undefined;
    readonly upcaster?: UpcasterId | undefined;
    readonly steps: NonEmpty<Step<string, NoInfer<S>, NoInfer<S>>>;
    readonly withdraw?:
      | {
          readonly roles: AnyRole | NonEmpty<AnyRole>;
          readonly states?: NonEmpty<NoInfer<S>> | undefined;
          readonly then?: readonly Effect[] | undefined;
          readonly guide?: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide) | undefined;
        }
      | undefined;
  },
): Protocol<Name, S, F, D> {
  const [s0, s1, ...sRest] = def.states;
  const states: readonly [S, S, ...S[]] = Object.freeze([s0, s1, ...sRest]);
  const resolveGuide = (
    g: Guide | ((data: FieldHandlesOfProtocolData<D>) => Guide) | undefined,
  ): string | undefined =>
    g === undefined
      ? undefined
      : typeof g === "function"
        ? g(protocolFieldHandles(def.data)).template
        : g.template;
  const resolvedGuide = resolveGuide(def.guide);
  const displayTitle = resolveGuide(def.display?.title);
  const displayPrompt = resolveGuide(def.display?.prompt);
  const displayLink = resolveGuide(def.display?.link);
  const resolvedDisplay: ProtocolDisplay | undefined =
    def.display !== undefined
      ? Object.freeze({
          ...(displayTitle !== undefined ? { title: displayTitle } : {}),
          ...(displayPrompt !== undefined ? { prompt: displayPrompt } : {}),
          ...(displayLink !== undefined ? { link: displayLink } : {}),
          ...(def.display.fields !== undefined
            ? { fields: Object.freeze(def.display.fields.map(fieldRefName)) }
            : {}),
          ...(def.display.sections !== undefined
            ? { sections: Object.freeze([...def.display.sections]) }
            : {}),
        })
      : undefined;
  const withdrawGuide = resolveGuide(def.withdraw?.guide);
  const resolvedWithdraw: ProtocolWithdraw<S> | undefined =
    def.withdraw !== undefined
      ? Object.freeze({
          roles: normalizeRoles(def.withdraw.roles),
          ...(def.withdraw.states !== undefined
            ? { states: freezeNonEmpty<S>(def.withdraw.states) }
            : {}),
          [THEN]: Object.freeze([...(def.withdraw.then ?? [])]),
          ...(withdrawGuide !== undefined ? { guide: withdrawGuide } : {}),
        })
      : undefined;
  const resolvedSlots: Rec<NonEmpty<S>> | undefined =
    def.slots !== undefined
      ? Object.freeze(
          Object.fromEntries(
            Object.entries(def.slots).map(([slotName, slotStates]) => [
              slotName,
              freezeNonEmpty<S>(slotStates),
            ]),
          ),
        )
      : undefined;
  return Object.freeze({
    kind: "protocol",
    name,
    states,
    start: def.start,
    final: freezeNonEmpty(def.final),
    ...(def.standing !== undefined ? { standing: Object.freeze([...def.standing]) } : {}),
    ...(def.orderBy !== undefined ? { orderBy: def.orderBy } : {}),
    ...(resolvedSlots !== undefined ? { slots: resolvedSlots } : {}),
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
    ...(def.brief !== undefined ? { brief: Object.freeze([...def.brief]) } : {}),
    roleBriefs: Object.freeze([...(def.roleBriefs ?? [])]),
    ...(resolvedDisplay !== undefined ? { display: resolvedDisplay } : {}),
    ...(resolvedGuide !== undefined ? { guide: resolvedGuide } : {}),
    children: Object.freeze([...(def.children ?? [])]),
    acks: Object.freeze([...(def.acks ?? [])]),
    ...(def.upcaster !== undefined ? { upcaster: def.upcaster } : {}),
    steps: freezeNonEmpty<AnyStep>(def.steps),
    ...(resolvedWithdraw !== undefined ? { withdraw: resolvedWithdraw } : {}),
  });
}

import { compile, type TelarSpecV1 } from "../spec.js";
import {
  ScenarioCompileError,
  type AdoptInput,
  type AnswerInput,
  type BindSeatInput,
  type CancelInput,
  type CaseBindingDescriptor,
  type CheckInput,
  type ClockInput,
  type ConfigInput,
  type DebtExpect,
  type EmptyBindings,
  type MessageBindingDescriptor,
  type MessageInput,
  type RunnerReportInput,
  type MessageKindInput,
  type NamespacedInput,
  type OpenInput,
  type ProtocolInput,
  type ReadInput,
  type RoleAvailabilityInput,
  type RoleDebtExpect,
  type RoleInput,
  type ScenarioBuilder,
  type ScenarioInit,
  type ScenarioStepV1,
  type ScopeAliasMap,
  type SeatBindingDescriptor,
  type ShapeInput,
  type SpecInput,
  type StepBindMap,
  type StepBindingDescriptor,
  type StepExpect,
  type TelarScenarioV1,
  type WaitInput,
  type WaitTargetInput,
  type WithdrawInput,
  type WorldConfig,
  type SourceNames,
  type WorldEventInput,
} from "./types.js";
import { STEP_ID_RE, STEP_NOTE_RE } from "./validate.js";

type Rec = Readonly<Record<string, unknown>>;
type StrRec = Record<string, string>;

const SCOPE_PREFIX_RE = /^[a-z0-9][a-z0-9_-]*$/;

export const absent: { readonly $absent: true } = Object.freeze({ $absent: true });

export function contains(substring: string): { readonly $contains: string } {
  return Object.freeze({ $contains: substring });
}

export function bindCase<const P extends string, const Par extends string = never>(
  protocol: ProtocolInput<P>,
  opts?: {
    readonly parent?: Par | undefined;
    readonly forRole?: RoleInput | undefined;
    readonly scope?: string | undefined;
    readonly index?: number | undefined;
  },
): CaseBindingDescriptor<Record<Par, string>, P> {
  return Object.freeze({
    kind: "case",
    protocol,
    ...(opts?.parent !== undefined ? { parent: opts.parent } : {}),
    ...(opts?.forRole !== undefined ? { forRole: opts.forRole } : {}),
    ...(opts?.scope !== undefined ? { scope: opts.scope } : {}),
    ...(opts?.index !== undefined ? { index: opts.index } : {}),
  });
}

export function bindSeatRef<const R extends string, const C extends string = never>(
  role: RoleInput<R>,
  opts?: {
    readonly case?: C | undefined;
    readonly scope?: string | undefined;
    readonly index?: number | undefined;
  },
): SeatBindingDescriptor<Record<C, string>, R> {
  return Object.freeze({
    kind: "seat",
    role,
    ...(opts?.case !== undefined ? { case: opts.case } : {}),
    ...(opts?.scope !== undefined ? { scope: opts.scope } : {}),
    ...(opts?.index !== undefined ? { index: opts.index } : {}),
  });
}

export function bindMessage<const MK extends string, const C extends string = never>(
  messageKind: MessageKindInput<MK>,
  opts?: {
    readonly case?: C | undefined;
    readonly index?: number | undefined;
  },
): MessageBindingDescriptor<Record<C, string>, MK> {
  return Object.freeze({
    kind: "message",
    messageKind,
    ...(opts?.case !== undefined ? { case: opts.case } : {}),
    ...(opts?.index !== undefined ? { index: opts.index } : {}),
  });
}

function isRec(value: unknown): value is Rec {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function resolveProtocol(p: ProtocolInput): string {
  return typeof p === "string" ? p : p.name;
}

function resolveRole(r: RoleInput): string {
  return typeof r === "string" ? r : r.name;
}

function resolveMessage(m: MessageKindInput): string {
  return typeof m === "string" ? m : m.name;
}

function resolveCheck(c: CheckInput): string {
  return typeof c === "string" ? c : c.id;
}

function resolveShape(s: ShapeInput): string {
  return typeof s === "string" ? s : s.name;
}

function resolveSpec(spec: SpecInput): string | TelarSpecV1 {
  if (typeof spec === "string") return spec;
  if ("kind" in spec) return compile(spec);
  return spec;
}

function declAlias(a: string): string {
  if (!a.startsWith("$") || a.length === 1 || a[1] === "$") {
    throw new ScenarioCompileError("alias", `invalid alias ${JSON.stringify(a)}`);
  }
  return a.slice(1);
}

function refAlias(a: string): string {
  return `$${declAlias(a)}`;
}

function addAliases(prev: ReadonlySet<string>, items: readonly string[]): ReadonlySet<string> {
  const next = new Set(prev);
  for (const a of items) {
    const name = declAlias(a);
    if (next.has(name)) {
      throw new ScenarioCompileError("alias", `duplicate scenario alias $${name}`);
    }
    next.add(name);
  }
  return next;
}

function omitUndef(rec: Rec): Rec {
  return Object.fromEntries(Object.entries(rec).filter(([, v]) => v !== undefined));
}

function mapAliasKeys<V>(
  rec: Readonly<Partial<Record<string, V>>> | undefined,
  fn: (v: V) => unknown = (v) => v,
): Rec | undefined {
  if (rec === undefined) return undefined;
  const entries: [string, unknown][] = [];
  for (const [k, v] of Object.entries(rec)) {
    if (v === undefined) continue;
    entries.push([refAlias(k), fn(v)]);
  }
  return Object.fromEntries(entries);
}

function normDebt(d: DebtExpect): Rec {
  return omitUndef({
    message: d.message !== undefined ? refAlias(d.message) : undefined,
    shape: resolveShape(d.shape),
    scope: d.scope,
    variants: d.variants,
    reason: d.reason,
    instructions: d.instructions,
  });
}

function isDebtArray(val: RoleDebtExpect): val is readonly DebtExpect[] {
  return Array.isArray(val);
}

function normRoleDebts(debts: Readonly<Record<string, RoleDebtExpect>>): Rec {
  const out: Record<string, unknown> = {};
  for (const [roleName, val] of Object.entries(debts)) {
    out[roleName] = isDebtArray(val) ? val.map(normDebt) : normDebt(val);
  }
  return out;
}

function normWorldConfig(world: WorldConfig): WorldConfig {
  if (world.seats === undefined) return world;
  const seats: Record<
    string,
    readonly { readonly onCase?: string; readonly onShape?: string; readonly payload: Rec }[]
  > = {};
  for (const [roleName, replies] of Object.entries(world.seats)) {
    seats[roleName] = replies.map((r) => ({
      ...(r.onCase !== undefined ? { onCase: r.onCase } : {}),
      ...(r.onShape !== undefined ? { onShape: resolveShape(r.onShape) } : {}),
      payload: r.payload,
    }));
  }
  return { ...world, seats };
}

function normExpect<C extends StrRec, S extends StrRec, M extends StrRec>(
  ex: StepExpect<C, S, M> | undefined,
): Rec | undefined {
  if (ex === undefined) return undefined;
  const world =
    ex.world === undefined
      ? undefined
      : omitUndef({
          awaitedChecks: ex.world.awaitedChecks?.map((c) => ({
            check: resolveCheck(c.check),
            args: c.args,
          })),
          calls: ex.world.calls,
        });
  return omitUndef({
    result: ex.result,
    states: mapAliasKeys(ex.states),
    phases: mapAliasKeys(ex.phases),
    data: mapAliasKeys(ex.data),
    debts: mapAliasKeys(ex.debts, normRoleDebts),
    seatDebts: mapAliasKeys(ex.seatDebts, (items) =>
      items.map((it) =>
        omitUndef({
          case: refAlias(it.case),
          shape: resolveShape(it.shape),
          reason: it.reason,
        }),
      ),
    ),
    views: mapAliasKeys(ex.views, (v) =>
      omitUndef({
        visibleCases: v.visibleCases?.map(refAlias),
        hiddenCases: v.hiddenCases?.map(refAlias),
        caseData: mapAliasKeys(v.caseData),
        guides: mapAliasKeys(v.guides),
      }),
    ),
    trail: ex.trail,
    world,
    extensions: ex.extensions,
  });
}

function normBind(
  bind: Readonly<Record<string, StepBindingDescriptor>>,
): Readonly<Record<string, Rec>> {
  const entries: [string, Rec][] = [];
  for (const [alias, desc] of Object.entries(bind)) {
    const bare = declAlias(alias);
    if (desc.kind === "case") {
      entries.push([
        bare,
        omitUndef({
          kind: "case",
          protocol: resolveProtocol(desc.protocol),
          parent: desc.parent !== undefined ? refAlias(desc.parent) : undefined,
          forRole: desc.forRole !== undefined ? resolveRole(desc.forRole) : undefined,
          scope: desc.scope,
          index: desc.index,
        }),
      ]);
    } else if (desc.kind === "seat") {
      entries.push([
        bare,
        omitUndef({
          kind: "seat",
          role: resolveRole(desc.role),
          case: desc.case !== undefined ? refAlias(desc.case) : undefined,
          scope: desc.scope,
          index: desc.index,
        }),
      ]);
    } else {
      entries.push([
        bare,
        omitUndef({
          kind: "message",
          messageKind: resolveMessage(desc.messageKind),
          case: desc.case !== undefined ? refAlias(desc.case) : undefined,
          index: desc.index,
        }),
      ]);
    }
  }
  return Object.fromEntries(entries);
}

function slug(v: unknown): string {
  const raw =
    typeof v === "string" || typeof v === "number" || typeof v === "boolean" ? String(v) : "";
  const clean = raw
    .replace(/^\$/, "")
    .toLowerCase()
    .replace(/[^a-z0-9/_.-]+/g, "-")
    .replace(/^[^a-z0-9]+|[-_/.]+$/g, "");
  return clean.length > 0 ? clean : "step";
}

function defaultStepIdBase(input: Rec): string {
  const kind = input["kind"];
  if (kind === "open") {
    return typeof input["as"] === "string"
      ? `open-${slug(input["as"])}`
      : `open-${slug(input["protocol"])}`;
  }
  if (kind === "bind-seat") return `bind-${slug(input["as"])}`;
  if (kind === "close-seat") return `close-seat-${slug(input["seat"])}`;
  if (kind === "runner-report") return `runner-report-${slug(input["seat"])}`;
  if (kind === "role-availability") {
    return `role-${slug(input["role"])}-${input["available"] === true ? "available" : "away"}`;
  }
  if (kind === "answer") {
    const c = slug(input["case"]);
    const p = isRec(input["payload"]) ? input["payload"] : undefined;
    if (p !== undefined && typeof p["_tag"] === "string") return `answer-${c}-${slug(p["_tag"])}`;
    if (p !== undefined && typeof p["option"] === "string") {
      return `answer-${c}-${slug(p["option"])}`;
    }
    return `answer-${c}-${slug(input["seat"])}`;
  }
  if (kind === "message") return `message-${slug(input["case"])}-${slug(input["messageKind"])}`;
  if (kind === "read") return `read-${slug(input["seat"])}-${slug(input["message"])}`;
  if (kind === "cancel") return `cancel-${slug(input["case"])}`;
  if (kind === "wait") return `wait-${slug(input["case"])}`;
  if (kind === "withdraw") return `withdraw-${slug(input["case"])}`;
  if (kind === "adopt") return "adopt-spec";
  if (kind === "world-event") {
    const ev = isRec(input["event"]) ? input["event"] : undefined;
    if (ev?.["kind"] === "check") {
      return `check-${slug(ev["check"])}-${ev["ok"] === true ? "ok" : "fail"}`;
    }
    if (ev?.["kind"] === "source") return `source-${slug(ev["source"])}-${slug(ev["name"])}`;
    return "world-event";
  }
  if (kind === "clock") {
    return input["advanceMs"] !== undefined
      ? `clock-advance-${slug(input["advanceMs"])}`
      : "clock-at";
  }
  return `ext-${slug(kind)}`;
}

function assertValidStepId(id: string): string {
  if (!STEP_ID_RE.test(id)) {
    throw new ScenarioCompileError("step.id", `invalid step id ${JSON.stringify(id)}`);
  }
  return id;
}

function formatStepNote(id: string, note?: string): string {
  return note !== undefined && note.length > 0 ? `[id:${id}] ${note}` : `[id:${id}]`;
}

function allocateStepId(
  prev: ReadonlySet<string>,
  input: Rec,
  explicitId?: string,
): { readonly id: string; readonly next: ReadonlySet<string> } {
  const next = new Set(prev);
  if (explicitId !== undefined) {
    const id = assertValidStepId(explicitId);
    if (next.has(id)) {
      throw new ScenarioCompileError("step.id", `duplicate scenario step id ${JSON.stringify(id)}`);
    }
    next.add(id);
    return { id, next };
  }
  const base = assertValidStepId(defaultStepIdBase(input));
  let candidate = base;
  let n = 2;
  while (next.has(candidate)) {
    candidate = `${base}-${String(n)}`;
    n += 1;
  }
  next.add(candidate);
  return { id: candidate, next };
}

function rewriteAliasRef(val: string, map: ReadonlyMap<string, string>): string {
  if (!val.startsWith("$")) return val;
  const mapped = map.get(val.slice(1));
  return mapped !== undefined ? `$${mapped}` : val;
}

function rewriteEmbedded(val: unknown, map: ReadonlyMap<string, string>): unknown {
  if (typeof val === "string") {
    return rewriteAliasRef(val, map);
  }
  if (Array.isArray(val)) {
    return val.map((el) => rewriteEmbedded(el, map));
  }
  if (!isRec(val)) return val;
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(val)) {
    if (k === "$absent" || k === "$contains") {
      out[k] = v;
    } else {
      const nextKey = k.startsWith("$") ? rewriteAliasRef(k, map) : k;
      out[nextKey] = rewriteEmbedded(v, map);
    }
  }
  return out;
}

function rewriteScopedStep(
  step: ScenarioStepV1,
  prefix: string,
  aliasMap: ReadonlyMap<string, string>,
): { readonly step: ScenarioStepV1; readonly id: string } {
  const match = typeof step.note === "string" ? STEP_NOTE_RE.exec(step.note) : null;
  if (match?.[1] === undefined) {
    throw new ScenarioCompileError("withScope", "scoped step is missing a step id");
  }
  const prefixedId = assertValidStepId(`${prefix}/${match[1]}`);
  const inputEntries: [string, unknown][] = [];
  for (const [k, v] of Object.entries(step.input)) {
    if (k === "as" && typeof v === "string") {
      inputEntries.push([k, aliasMap.get(v) ?? v]);
    } else {
      inputEntries.push([k, rewriteEmbedded(v, aliasMap)]);
    }
  }
  const input: Rec = Object.fromEntries(inputEntries);

  let bind: Readonly<Record<string, Rec>> | undefined;
  if (step.bind !== undefined) {
    const bindEntries: [string, Rec][] = [];
    for (const [k, v] of Object.entries(step.bind)) {
      const nextAlias = aliasMap.get(k) ?? k;
      const rewrittenDesc = rewriteEmbedded(v, aliasMap);
      bindEntries.push([nextAlias, isRec(rewrittenDesc) ? rewrittenDesc : v]);
    }
    bind = Object.fromEntries(bindEntries);
  }

  const rewrittenExpect =
    step.expect !== undefined ? rewriteEmbedded(step.expect, aliasMap) : undefined;
  const expectObj = isRec(rewrittenExpect) ? rewrittenExpect : undefined;

  return {
    id: prefixedId,
    step: {
      note: formatStepNote(prefixedId, match[2]),
      input,
      ...(bind !== undefined ? { bind } : {}),
      ...(expectObj !== undefined ? { expect: expectObj } : {}),
    },
  };
}

interface BuilderState {
  readonly id: string;
  readonly title: string;
  readonly stories?: readonly string[] | undefined;
  readonly spec: string | TelarSpecV1;
  readonly config?: ConfigInput | undefined;
  readonly world?: WorldConfig | undefined;
  readonly aliases: ReadonlySet<string>;
  readonly stepIds: ReadonlySet<string>;
  readonly steps: readonly ScenarioStepV1[];
}

interface RawStepOptions {
  readonly id?: string | undefined;
  readonly note?: string | undefined;
  readonly bind?: StepBindMap | undefined;
  readonly expect?: StepExpect<StrRec, StrRec, StrRec> | undefined;
}

const builderStates = new WeakMap<object, BuilderState>();

function openWire(input: OpenInput, alias?: string): Rec {
  return omitUndef({
    kind: "open",
    protocol: resolveProtocol(input.protocol),
    parent: input.parent !== undefined ? refAlias(input.parent) : undefined,
    forRole: input.forRole !== undefined ? resolveRole(input.forRole) : undefined,
    scope: input.scope,
    data: input.data,
    as: alias !== undefined ? declAlias(alias) : undefined,
  });
}

function bindSeatWire(input: BindSeatInput, alias: string): Rec {
  const base = {
    kind: "bind-seat",
    binding: input.binding,
    role: resolveRole(input.role),
    as: declAlias(alias),
    ...(input.labels !== undefined ? { labels: input.labels } : {}),
  };
  if (input.binding === "case") {
    return { ...base, case: refAlias(input.case) };
  }
  if (input.binding === "field") {
    return { ...base, field: input.field, value: input.value };
  }
  if (input.binding === "ancestor") {
    return { ...base, protocol: resolveProtocol(input.protocol), case: refAlias(input.case) };
  }
  return base;
}

function worldEventWire(event: WorldEventInput): Rec {
  if (event.kind === "check") {
    return {
      kind: "world-event",
      event: omitUndef({
        kind: "check",
        check: resolveCheck(event.check),
        args: event.args,
        ok: event.ok,
        hint: event.hint,
        evidence: event.evidence,
      }),
    };
  }
  return { kind: "world-event", event: { kind: "source", instance: event.instance } };
}

function waitTargetWire(target: WaitTargetInput): Rec {
  if (target.kind === "case") {
    return { kind: "case", case: refAlias(target.case) };
  }
  return {
    kind: "check",
    check: resolveCheck(target.check),
    args: target.args ?? {},
  };
}

function clockWire(input: ClockInput): Rec {
  return omitUndef({
    kind: "clock",
    at: "at" in input ? input.at : undefined,
    advanceMs: "advanceMs" in input ? input.advanceMs : undefined,
  });
}

function createBuilder<
  C extends StrRec = EmptyBindings,
  S extends StrRec = EmptyBindings,
  M extends StrRec = EmptyBindings,
>(state: BuilderState): ScenarioBuilder<C, S, M>;
function createBuilder(state: BuilderState): ScenarioBuilder<StrRec, StrRec, StrRec> {
  const pushStep = (
    input: Rec,
    options?: RawStepOptions,
    extraAliases: readonly string[] = [],
  ): ScenarioBuilder<StrRec, StrRec, StrRec> => {
    const bindAliases = options?.bind !== undefined ? Object.keys(options.bind) : [];
    const nextAliases =
      extraAliases.length > 0 || bindAliases.length > 0
        ? addAliases(state.aliases, [...extraAliases, ...bindAliases])
        : state.aliases;
    const { id, next: stepIds } = allocateStepId(state.stepIds, input, options?.id);
    const bindWire = options?.bind !== undefined ? normBind(options.bind) : undefined;
    const expectWire = normExpect(options?.expect);
    const nextStep: ScenarioStepV1 = {
      note: formatStepNote(id, options?.note),
      input,
      ...(bindWire !== undefined ? { bind: bindWire } : {}),
      ...(expectWire !== undefined ? { expect: expectWire } : {}),
    };
    return createBuilder({
      ...state,
      aliases: nextAliases,
      stepIds,
      steps: [...state.steps, nextStep],
    });
  };

  function withScopeImpl<
    const CM extends Readonly<Record<string, string>>,
    const SM extends Readonly<Record<string, string>>,
    const MM extends Readonly<Record<string, string>> = EmptyBindings,
    NC extends StrRec = StrRec,
    NS extends StrRec = StrRec,
    NM extends StrRec = EmptyBindings,
  >(
    prefix: string,
    map: { readonly cases: CM; readonly seats: SM; readonly messages?: MM },
    fn: (
      sub: ScenarioBuilder<
        ScopeAliasMap<StrRec, CM>,
        ScopeAliasMap<StrRec, SM>,
        ScopeAliasMap<StrRec, MM>
      >,
    ) => ScenarioBuilder<NC, NS, NM>,
  ): ScenarioBuilder<StrRec, StrRec, StrRec> {
    if (!SCOPE_PREFIX_RE.test(prefix)) {
      throw new ScenarioCompileError("withScope", `invalid scope prefix ${JSON.stringify(prefix)}`);
    }
    const aliasMap = new Map<string, string>();
    const localInit = new Set<string>();
    const allEntries: [string, string][] = [
      ...Object.entries(map.cases),
      ...Object.entries(map.seats),
      ...(map.messages !== undefined ? Object.entries(map.messages) : []),
    ];
    for (const [localAlias, outerAlias] of allEntries) {
      const localName = declAlias(localAlias);
      const outerName = declAlias(outerAlias);
      if (!state.aliases.has(outerName)) {
        throw new ScenarioCompileError(
          "withScope",
          `unbound outer alias $${outerName} in withScope(${JSON.stringify(prefix)})`,
        );
      }
      if (localInit.has(localName)) {
        throw new ScenarioCompileError(
          "withScope",
          `duplicate local alias $${localName} in withScope(${JSON.stringify(prefix)})`,
        );
      }
      localInit.add(localName);
      aliasMap.set(localName, outerName);
    }

    const sub = createBuilder<
      ScopeAliasMap<StrRec, CM>,
      ScopeAliasMap<StrRec, SM>,
      ScopeAliasMap<StrRec, MM>
    >({
      ...state,
      aliases: localInit,
      stepIds: new Set<string>(),
      steps: [],
    });
    const result = fn(sub);
    const inner = builderStates.get(result);
    if (inner === undefined) {
      throw new ScenarioCompileError(
        "withScope",
        "withScope callback must return a builder derived from its argument",
      );
    }

    const nextAliases = new Set(state.aliases);
    for (const localName of inner.aliases) {
      if (localInit.has(localName)) continue;
      const wireName = `${prefix}_${localName}`;
      if (nextAliases.has(wireName)) {
        throw new ScenarioCompileError("withScope", `duplicate scenario alias $${wireName}`);
      }
      nextAliases.add(wireName);
      aliasMap.set(localName, wireName);
    }

    const nextStepIds = new Set(state.stepIds);
    const appended: ScenarioStepV1[] = [];
    for (const step of inner.steps) {
      const { step: rewritten, id } = rewriteScopedStep(step, prefix, aliasMap);
      if (nextStepIds.has(id)) {
        throw new ScenarioCompileError(
          "withScope",
          `duplicate scenario step id ${JSON.stringify(id)}`,
        );
      }
      nextStepIds.add(id);
      appended.push(rewritten);
    }

    return createBuilder({
      ...state,
      aliases: nextAliases,
      stepIds: nextStepIds,
      steps: [...state.steps, ...appended],
    });
  }

  const builder: ScenarioBuilder<StrRec, StrRec, StrRec> = {
    world(world: WorldConfig) {
      return createBuilder({ ...state, world: normWorldConfig(world) });
    },
    config(config: ConfigInput) {
      return createBuilder({ ...state, config });
    },
    open(alias: string, input: OpenInput, options?: RawStepOptions) {
      return pushStep(openWire(input, alias), options, [alias]);
    },
    openUnbound(input: OpenInput, options?: RawStepOptions) {
      return pushStep(openWire(input), options);
    },
    bindSeat(alias: string, input: BindSeatInput, options?: RawStepOptions) {
      return pushStep(bindSeatWire(input, alias), options, [alias]);
    },
    closeSeat(seat: string, options?: RawStepOptions) {
      return pushStep({ kind: "close-seat", seat: refAlias(seat) }, options);
    },
    runnerReport(input: RunnerReportInput, options?: RawStepOptions) {
      const r = input.report;
      const report = omitUndef({ ref: r.ref, state: r.state, holder: r.holder, work: r.work });
      return pushStep({ kind: "runner-report", seat: refAlias(input.seat), report }, options);
    },
    roleAvailability(input: RoleAvailabilityInput, options?: RawStepOptions) {
      return pushStep(
        omitUndef({
          kind: "role-availability",
          role: resolveRole(input.role),
          available: input.available,
          reason: input.reason,
        }),
        options,
      );
    },
    answer(input: AnswerInput, options?: RawStepOptions) {
      return pushStep(
        omitUndef({
          kind: "answer",
          case: refAlias(input.case),
          seat: refAlias(input.seat),
          message: input.message !== undefined ? refAlias(input.message) : undefined,
          payload: input.payload,
        }),
        options,
      );
    },
    message(input: MessageInput, options?: RawStepOptions) {
      return pushStep(
        {
          kind: "message",
          case: refAlias(input.case),
          seat: refAlias(input.seat),
          toRole: resolveRole(input.toRole),
          messageKind: resolveMessage(input.messageKind),
          payload: input.payload,
        },
        options,
      );
    },
    read(input: ReadInput, options?: RawStepOptions) {
      return pushStep(
        {
          kind: "read",
          seat: refAlias(input.seat),
          message: refAlias(input.message),
        },
        options,
      );
    },
    worldEvent(event: WorldEventInput, options?: RawStepOptions) {
      return pushStep(worldEventWire(event), options);
    },
    clock(input: ClockInput, options?: RawStepOptions) {
      return pushStep(clockWire(input), options);
    },
    cancel(input: CancelInput, options?: RawStepOptions) {
      return pushStep(
        { kind: "cancel", case: refAlias(input.case), reason: input.reason },
        options,
      );
    },
    wait(input: WaitInput, options?: RawStepOptions) {
      return pushStep(
        omitUndef({
          kind: "wait",
          case: refAlias(input.case),
          seat: refAlias(input.seat),
          targets: input.targets.map(waitTargetWire),
          reason: input.reason,
        }),
        options,
      );
    },
    withdraw(input: WithdrawInput, options?: RawStepOptions) {
      return pushStep(
        omitUndef({
          kind: "withdraw",
          case: refAlias(input.case),
          seat: refAlias(input.seat),
          reason: input.reason,
        }),
        options,
      );
    },
    adopt(input: AdoptInput, options?: RawStepOptions) {
      return pushStep(
        omitUndef({
          kind: "adopt",
          spec: resolveSpec(input.spec),
          migration: input.migration,
        }),
        options,
      );
    },
    extension(input: NamespacedInput, options?: RawStepOptions) {
      return pushStep(input, options);
    },
    withScope: withScopeImpl,
    build(): TelarScenarioV1 {
      const steps: readonly ScenarioStepV1[] = Object.freeze([...state.steps]);
      return Object.freeze({
        format: "telar.scenario/1",
        id: state.id,
        title: state.title,
        ...(state.stories !== undefined ? { stories: Object.freeze([...state.stories]) } : {}),
        spec: state.spec,
        ...(state.config !== undefined ? { config: state.config } : {}),
        ...(state.world !== undefined ? { world: state.world } : {}),
        steps,
      });
    },
  };

  builderStates.set(builder, state);
  return builder;
}

export function scenario<const Cfg extends ConfigInput | undefined = undefined>(
  init: ScenarioInit & { readonly config?: Cfg },
): ScenarioBuilder<EmptyBindings, EmptyBindings, EmptyBindings, SourceNames<Cfg>>;
export function scenario(init: ScenarioInit): ScenarioBuilder {
  return createBuilder({
    id: init.id,
    title: init.title,
    stories: init.stories,
    spec: resolveSpec(init.spec),
    config: init.config,
    world: init.world !== undefined ? normWorldConfig(init.world) : undefined,
    aliases: new Set<string>(),
    stepIds: new Set<string>(),
    steps: [],
  });
}

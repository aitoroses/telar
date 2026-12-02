import {
  SpecCompileError,
  answer,
  check,
  compile,
  contract,
  engine,
  fields,
  fromAnswer,
  installation,
  literal,
  protocol,
  role,
  seat,
  set,
  step,
  t,
  type AnyCheck,
  type AnyFieldSchemaEntry,
  type AnyRole,
  type AnyStep,
  type AnyTypeDef,
  type Check,
  type CheckDecl,
  type Effect,
  type FieldSchemaMap,
  type JsonObject,
  type NonEmpty,
  type Protocol,
  type ProtocolDecl,
  type Role,
  type SeatLabelsDecl,
  type TypeDef,
  type TypeSchema,
} from "../spec.js";
import type { EvaluatorId, StdEvaluatorId } from "../evaluator.js";
import { typedRef } from "./brief.js";
import { compareNumber, type compareNumberArgs } from "./compare.js";

type Rec<V> = Readonly<Record<string, V>>;

export const LADDER_EVALUATOR_ID = "telar.std/ladder/1" as const;

const ID_RE = /^[a-z][a-z0-9-]*$/;
const RESERVED_KIND_FIELDS = new Set(["cost", "rationale"]);
const RESERVED_RECORD_FIELDS = new Set([
  "question",
  "questionVersion",
  "inputHash",
  "seat",
  "rung",
  "cost",
]);
const RESERVED_DATA_FIELDS = new Set([
  "question",
  "questionVersion",
  "outcomes",
  "input",
  "subject",
  "inputHash",
  "answers",
  "lastRationale",
  "settled",
  "settledRungIndex",
]);

export interface ChoiceKindDef<O extends string = string> {
  readonly kind: "choice";
  readonly options: NonEmpty<O>;
  readonly evidenceRequired: boolean;
  readonly typedRef?: AnyTypeDef | undefined;
  readonly annotated: boolean;
}

export interface CustomKindDef<O extends string = string> {
  readonly kind: "custom";
  readonly fields: FieldSchemaMap;
  readonly outcomes: NonEmpty<O>;
  readonly record: readonly string[];
}

export type JudgmentKindDef<O extends string = string> = ChoiceKindDef<O> | CustomKindDef<O>;

export interface JudgmentRung {
  readonly role: AnyRole;
  readonly label: string;
}

export interface LadderRung extends JudgmentRung {
  readonly threshold: number;
}

export interface JudgmentPolicyDef {
  readonly evaluator: EvaluatorId | StdEvaluatorId;
  readonly params: JsonObject;
  readonly paramsSchema: AnyTypeDef;
}

export interface LadderPolicy {
  readonly rungs: NonEmpty<JudgmentRung>;
  readonly policy: JudgmentPolicyDef;
}

export interface JudgmentInput<Q extends string = string, O extends string = string> {
  readonly question: Q;
  readonly questionVersion?: string | undefined;
  readonly input: AnyTypeDef;
  readonly extraData?: FieldSchemaMap | undefined;
  readonly rationale?: TypeDef<string> | undefined;
  readonly kind: JudgmentKindDef<O>;
  readonly rungs: NonEmpty<JudgmentRung>;
  readonly policy: JudgmentPolicyDef;
  readonly outcomeEffects?: Partial<Readonly<Record<O, readonly Effect[]>>> | undefined;
}

export interface JudgmentProtocolBundle<Q extends string = string, O extends string = string> {
  readonly question: Q;
  readonly outcomes: NonEmpty<O>;
  readonly protocol: Protocol<Q, string, `settled-${O}`>;
  readonly policyCheck: AnyCheck;
  readonly rungLabels: Rec<NonEmpty<string>>;
}

export interface JudgmentFragment {
  readonly checks: Rec<CheckDecl>;
  readonly protocols: Rec<ProtocolDecl>;
  readonly roles: Rec<{ readonly seatLabels: SeatLabelsDecl }>;
  readonly schemas: Rec<TypeSchema>;
}

function failJudgment(path: string, message: string): never {
  throw new SpecCompileError(path, message);
}

function assertIdentifier(value: string, path: string): void {
  if (!ID_RE.test(value)) {
    failJudgment(path, `invalid identifier ${JSON.stringify(value)}`);
  }
}

export function choiceKind<const O extends string>(opts: {
  readonly options: NonEmpty<O>;
  readonly evidenceRequired?: boolean | undefined;
  readonly typedRef?: AnyTypeDef | undefined;
  readonly annotated?: boolean | undefined;
}): ChoiceKindDef<O> {
  return Object.freeze({
    kind: "choice",
    options: opts.options,
    evidenceRequired: opts.evidenceRequired ?? false,
    ...(opts.typedRef !== undefined ? { typedRef: opts.typedRef } : {}),
    annotated: opts.annotated ?? false,
  });
}

export function customKind<const O extends string>(opts: {
  readonly fields: FieldSchemaMap;
  readonly outcomes: NonEmpty<O>;
  readonly record: readonly string[];
}): CustomKindDef<O> {
  return Object.freeze({
    kind: "custom",
    fields: opts.fields,
    outcomes: opts.outcomes,
    record: Object.freeze([...opts.record]),
  });
}

const ladderParamsSchema: AnyTypeDef = t.struct({
  thresholds: t.array(t.number({ min: 0, max: 1 })),
});

export function ladder(rungs: readonly LadderRung[], last: JudgmentRung): LadderPolicy {
  const thresholds: number[] = [];
  const allRungs: JudgmentRung[] = [];
  const seen = new Set<string>();
  for (const r of rungs) {
    if (!Number.isFinite(r.threshold) || r.threshold < 0 || r.threshold > 1) {
      failJudgment("ladder.rungs", `threshold ${String(r.threshold)} must be in [0, 1]`);
    }
    thresholds.push(r.threshold);
    allRungs.push({ role: r.role, label: r.label });
  }
  allRungs.push(last);
  for (const r of allRungs) {
    assertIdentifier(r.label, "ladder.rungs");
    const key = `${r.role.name}/${r.label}`;
    if (seen.has(key)) {
      failJudgment("ladder.rungs", `duplicate rung ${key}`);
    }
    seen.add(key);
  }
  const [first, ...rest] = allRungs;
  if (first === undefined) {
    failJudgment("ladder.rungs", "ladder requires at least one rung");
  }
  const rungsTuple: NonEmpty<JudgmentRung> = Object.freeze([first, ...rest]);
  return Object.freeze({
    rungs: rungsTuple,
    policy: Object.freeze({
      evaluator: LADDER_EVALUATOR_ID,
      params: Object.freeze({ thresholds }),
      paramsSchema: ladderParamsSchema,
    }),
  });
}

export function withRungLabels<const Name extends string>(
  base: Role<Name>,
  labels: NonEmpty<string>,
): Role<Name, { readonly rung: NonEmpty<string> }> {
  const merged = new Set<string>(base.seatLabels?.["rung"] ?? []);
  for (const label of labels) merged.add(label);
  const sorted = [...merged].toSorted();
  const [first, ...rest] = sorted;
  if (first === undefined) {
    failJudgment(`roles.${base.name}`, "rung labels must be non-empty");
  }
  return role(base.name, {
    view: base.view,
    ...(base.includePredecessor !== undefined
      ? { includePredecessor: base.includePredecessor }
      : {}),
    seatLabels: { rung: [first, ...rest] },
  });
}

interface ResolvedKind<O extends string> {
  readonly fields: FieldSchemaMap;
  readonly outcomes: NonEmpty<O>;
  readonly record: readonly string[];
}

function resolveKind<O extends string>(kind: JudgmentKindDef<O>, q: string): ResolvedKind<O> {
  if (kind.kind === "choice") {
    const seen = new Set<string>();
    for (const o of kind.options) {
      assertIdentifier(o, `${q}.kind.options`);
      if (seen.has(o)) failJudgment(`${q}.kind.options`, `duplicate option ${JSON.stringify(o)}`);
      seen.add(o);
    }
    const nonEmpty = t.string({ nonEmpty: true });
    const refSchema: AnyTypeDef =
      kind.typedRef ??
      (kind.annotated ? typedRef : t.struct({ kind: nonEmpty, id: nonEmpty, title: nonEmpty }));
    const evidenceArr = t.array(
      refSchema,
      kind.annotated
        ? { description: "Typed references supporting the answer", audience: "agent" }
        : undefined,
    );
    const fieldsMap: FieldSchemaMap = {
      option: t.enum(
        kind.options,
        kind.annotated
          ? { description: "Chosen option id from the question", audience: "agent" }
          : undefined,
      ),
      probability: t.number({
        min: 0,
        max: 1,
        ...(kind.annotated
          ? { description: "Confidence in the chosen option between 0 and 1", audience: "agent" }
          : {}),
      }),
      evidence: kind.evidenceRequired ? evidenceArr : t.optional(evidenceArr),
    };
    return { fields: fieldsMap, outcomes: kind.options, record: ["option", "probability"] };
  }

  const seenOutcomes = new Set<string>();
  for (const o of kind.outcomes) {
    assertIdentifier(o, `${q}.kind.outcomes`);
    if (seenOutcomes.has(o)) {
      failJudgment(`${q}.kind.outcomes`, `duplicate outcome ${JSON.stringify(o)}`);
    }
    seenOutcomes.add(o);
  }
  for (const fieldName of Object.keys(kind.fields)) {
    if (RESERVED_KIND_FIELDS.has(fieldName)) {
      failJudgment(
        `${q}.kind.fields.${fieldName}`,
        `reserved kind field ${JSON.stringify(fieldName)}`,
      );
    }
  }
  const seenRecord = new Set<string>();
  for (const recField of kind.record) {
    if (RESERVED_RECORD_FIELDS.has(recField)) {
      failJudgment(`${q}.kind.record`, `reserved record field ${JSON.stringify(recField)}`);
    }
    const decl = kind.fields[recField];
    if (decl === undefined || decl.kind === "optional") {
      failJudgment(
        `${q}.kind.record`,
        `record field ${JSON.stringify(recField)} must name a required kind field`,
      );
    }
    if (seenRecord.has(recField)) {
      failJudgment(`${q}.kind.record`, `duplicate record field ${JSON.stringify(recField)}`);
    }
    seenRecord.add(recField);
  }
  return { fields: kind.fields, outcomes: kind.outcomes, record: kind.record };
}

function collectRungLabels(rungs: NonEmpty<JudgmentRung>, q: string): Rec<NonEmpty<string>> {
  const byRole = new Map<string, Set<string>>();
  for (const r of rungs) {
    assertIdentifier(r.label, `${q}.rungs`);
    const setForRole = byRole.get(r.role.name) ?? new Set<string>();
    if (setForRole.has(r.label)) {
      failJudgment(`${q}.rungs`, `duplicate rung label ${r.role.name}/${r.label}`);
    }
    setForRole.add(r.label);
    byRole.set(r.role.name, setForRole);
  }
  const out: Record<string, NonEmpty<string>> = {};
  for (const [roleName, labels] of [...byRole.entries()].toSorted(([a], [b]) =>
    a.localeCompare(b),
  )) {
    const sorted = [...labels].toSorted();
    const [first, ...rest] = sorted;
    if (first !== undefined) {
      out[roleName] = [first, ...rest];
    }
  }
  return out;
}

export function judgmentProtocol<const Q extends string, const O extends string>(
  def: JudgmentInput<Q, O>,
): JudgmentProtocolBundle<Q, O> {
  assertIdentifier(def.question, "question");
  const q = def.question;
  const resolved = resolveKind(def.kind, q);
  const rungLabels = collectRungLabels(def.rungs, q);

  const nonEmpty = t.string({ nonEmpty: true });
  const annotated = def.kind.kind === "choice" && def.kind.annotated;
  const rationale =
    def.rationale ??
    (annotated
      ? t.string({
          nonEmpty: true,
          description: "Why this option was chosen",
          audience: "agent",
        })
      : nonEmpty);
  const outcomeSchema = t.enum(resolved.outcomes);
  const rungIndex = t.int({ min: 0 });
  const costSchema = t.number({
    min: 0,
    ...(annotated
      ? { description: "Estimated cost of this answer in USD", audience: "agent" }
      : {}),
  });

  const answerFields: Record<string, AnyFieldSchemaEntry> = {
    ...resolved.fields,
    cost: costSchema,
    rationale,
  };
  const answerContract = contract(`${q}-answer`, answerFields);

  const recordFields: Record<string, AnyFieldSchemaEntry> = {
    question: nonEmpty,
    questionVersion: nonEmpty,
    inputHash: nonEmpty,
    seat: nonEmpty,
    rung: rungIndex,
    cost: costSchema,
  };
  for (const name of resolved.record) {
    const decl = resolved.fields[name];
    if (decl !== undefined) {
      recordFields[name] = decl;
    }
  }
  const recordContract = contract(`${q}-record`, recordFields);

  const policyArgsContract = contract(`${q}-policy-args`, {
    answers: t.array(recordContract),
    params: def.policy.paramsSchema,
    rung: rungIndex,
    rungCount: t.int({ min: 1 }),
    expect: t.union(
      {
        continue: {},
        settle: { outcome: outcomeSchema },
      },
      { tag: "kind" },
    ),
  });

  const policyCheck = check(`${q}.policy`, {
    input: policyArgsContract,
    evaluator: def.policy.evaluator,
  });

  if (def.extraData !== undefined) {
    for (const fieldName of Object.keys(def.extraData)) {
      if (RESERVED_DATA_FIELDS.has(fieldName)) {
        failJudgment(
          `${q}.extraData.${fieldName}`,
          `reserved judgment data field ${JSON.stringify(fieldName)}`,
        );
      }
    }
  }

  const dataFields = fields({
    ...def.extraData,
    question: def.questionVersion !== undefined ? t.literal(q) : nonEmpty,
    questionVersion: def.questionVersion !== undefined ? t.literal(def.questionVersion) : nonEmpty,
    outcomes: t.array(outcomeSchema, { nonEmpty: true }),
    input: def.input,
    subject: t.optional(nonEmpty),
    inputHash: engine.digestOf(nonEmpty, "input", { allowFromParentEffect: false }),
    answers: engine(t.array(recordContract), { default: [], allowFromParentEffect: false }),
    lastRationale: engine(t.optional(rationale)),
    settled: engine(t.optional(outcomeSchema)),
    settledRungIndex: engine(t.optional(rungIndex)),
  });

  const statesList: string[] = [];
  const stepsList: AnyStep[] = [];
  const rungCount = def.rungs.length;

  def.rungs.forEach((r, k) => {
    const askingState = `asking-${String(k)}`;
    const decidingState = `deciding-${String(k)}`;
    statesList.push(askingState, decidingState);

    const recordValue: Record<string, unknown> = {
      question: dataFields.question,
      questionVersion: dataFields.questionVersion,
      inputHash: dataFields.inputHash,
      seat: seat.id,
      rung: literal(k),
      cost: fromAnswer("cost"),
    };
    for (const recField of resolved.record) {
      recordValue[recField] = fromAnswer(recField);
    }

    const rungRole = withRungLabels(r.role, [r.label]);
    const appendRecordEffect: Effect = Object.freeze({
      kind: "record-data-effect",
      mode: "append",
      targetField: dataFields.answers.name,
      source: recordValue,
    });
    stepsList.push(
      step(`answer-${String(k)}`, {
        from: askingState,
        to: decidingState,
        needs: [
          answer(rungRole, answerContract, {
            seatLabel: { key: "rung", values: [r.label] },
          }),
        ],
        then: [appendRecordEffect, set(dataFields.lastRationale, fromAnswer("rationale"))],
      }),
    );

    for (const o of resolved.outcomes) {
      const extraEffects = def.outcomeEffects?.[o] ?? [];
      stepsList.push(
        step(`settle-${String(k)}-${o}`, {
          from: decidingState,
          to: `settled-${o}`,
          needs: [
            policyCheck({
              answers: dataFields.answers,
              params: literal(def.policy.params),
              rung: literal(k),
              rungCount: literal(rungCount),
              expect: literal({ kind: "settle", outcome: o }),
            }),
          ],
          then: [
            set(dataFields.settled, literal(o)),
            set(dataFields.settledRungIndex, literal(k)),
            ...extraEffects,
          ],
        }),
      );
    }

    if (k < rungCount - 1) {
      stepsList.push(
        step(`continue-${String(k)}`, {
          from: decidingState,
          to: `asking-${String(k + 1)}`,
          needs: [
            policyCheck({
              answers: dataFields.answers,
              params: literal(def.policy.params),
              rung: literal(k),
              rungCount: literal(rungCount),
              expect: literal({ kind: "continue" }),
            }),
          ],
        }),
      );
    }
  });

  const finals: NonEmpty<`settled-${O}`> = [
    `settled-${resolved.outcomes[0]}`,
    ...resolved.outcomes.slice(1).map((o): `settled-${O}` => `settled-${o}`),
  ];
  const allStates = [...statesList, ...finals];
  const [st0, st1, ...stRest] = allStates;
  const [step0, ...stepRest] = stepsList;
  if (st0 === undefined || st1 === undefined || step0 === undefined) {
    failJudgment(q, "judgment requires at least one rung");
  }

  const built = protocol(q, {
    states: [st0, st1, ...stRest],
    start: "asking-0",
    final: finals,
    data: dataFields,
    dataName: `${q}-data`,
    openDataName: `${q}-open`,
    steps: [step0, ...stepRest],
  });

  return Object.freeze({
    question: q,
    outcomes: resolved.outcomes,
    protocol: built,
    policyCheck,
    rungLabels,
  });
}

export function compileJudgmentFragment<const Q extends string, const O extends string>(
  def: JudgmentInput<Q, O>,
): JudgmentFragment {
  const bundle = judgmentProtocol(def);
  const roleMap = new Map<string, AnyRole>();
  for (const r of def.rungs) {
    if (!roleMap.has(r.role.name)) {
      const labels = bundle.rungLabels[r.role.name];
      roleMap.set(r.role.name, labels !== undefined ? withRungLabels(r.role, labels) : r.role);
    }
  }
  const rolesList = [...roleMap.values()];
  if (rolesList.length === 0) {
    failJudgment(def.question, "judgment requires at least one rung");
  }
  const spec = compile(
    installation({
      name: `${def.question}-fragment`,
      roles: rolesList,
      classes: [],
      root: bundle.protocol,
      protocols: [bundle.protocol],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  );

  const roles: Record<string, { readonly seatLabels: SeatLabelsDecl }> = {};
  for (const [roleName, labels] of Object.entries(bundle.rungLabels)) {
    const [first, ...rest] = labels;
    roles[roleName] = { seatLabels: { rung: [first, ...rest] } };
  }

  return Object.freeze({
    checks: spec.checks,
    protocols: spec.protocols,
    roles,
    schemas: spec.schemas,
  });
}

export function judgmentOverrideProtocol<const Q extends string, const O extends string>(def: {
  readonly question: Q;
  readonly outcomes: NonEmpty<O>;
  readonly rungs: NonEmpty<JudgmentRung>;
  readonly rationale?: TypeDef<string> | undefined;
  readonly compareNumberCheck?: Check<string, typeof compareNumberArgs> | undefined;
}): Protocol<`${Q}-override`, string, "overridden"> | undefined {
  if (def.rungs.length < 2) return undefined;
  assertIdentifier(def.question, "question");
  const protoName: `${Q}-override` = `${def.question}-override`;
  const nonEmpty = t.string({ nonEmpty: true });
  const optionSchema = t.enum(def.outcomes);
  const rationale = def.rationale ?? nonEmpty;
  const cmpNum = def.compareNumberCheck ?? compareNumber;

  const overrideAnswer = contract(`${protoName}-answer`, {
    option: t.enum(def.outcomes, {
      description: "Option id that replaces the settled option",
      audience: "agent",
    }),
    rationale,
  });

  const dataFields = fields({
    judgment: nonEmpty,
    settled: engine.fromPredecessor(optionSchema, "settled"),
    settledRungIndex: engine.fromPredecessor(t.int({ min: 0 }), "settledRungIndex"),
    option: engine(t.optional(optionSchema)),
    rationale: engine(t.optional(rationale)),
  });

  const belowCount = def.rungs.length - 1;
  const overridingStates: string[] = [];
  const stepsList: AnyStep[] = [];

  for (let k = 0; k < belowCount; k += 1) {
    const stateName = `overriding-${String(k)}`;
    overridingStates.push(stateName);
    stepsList.push(
      step(`route-${String(k)}`, {
        from: "routing",
        to: stateName,
        needs: [cmpNum({ left: dataFields.settledRungIndex, op: "eq", right: k })],
      }),
    );
  }

  for (let k = 0; k < belowCount; k += 1) {
    const higher = new Map<string, { readonly role: AnyRole; readonly labels: string[] }>();
    for (const r of def.rungs.slice(k + 1)) {
      const existing = higher.get(r.role.name);
      if (existing !== undefined) {
        existing.labels.push(r.label);
      } else {
        higher.set(r.role.name, { role: r.role, labels: [r.label] });
      }
    }
    for (const [roleName, entry] of higher) {
      const [l0, ...lRest] = entry.labels;
      if (l0 === undefined) continue;
      const rungRole = withRungLabels(entry.role, [l0, ...lRest]);
      stepsList.push(
        step(`override-${String(k)}-${roleName}`, {
          from: `overriding-${String(k)}`,
          to: "overridden",
          needs: [
            answer(rungRole, overrideAnswer, {
              seatLabel: { key: "rung", values: [l0, ...lRest] },
            }),
          ],
          then: [
            set(dataFields.option, fromAnswer("option")),
            set(dataFields.rationale, fromAnswer("rationale")),
          ],
        }),
      );
    }
  }

  const [step0, ...stepRest] = stepsList;
  const [ov0, ...ovRest] = overridingStates;
  if (step0 === undefined || ov0 === undefined) return undefined;

  return protocol(protoName, {
    states: ["routing", ov0, ...ovRest, "overridden"],
    start: "routing",
    final: ["overridden"],
    data: dataFields,
    dataName: `${protoName}-data`,
    openDataName: `${protoName}-open`,
    predecessor: {
      field: dataFields.judgment,
      protocol: { kind: "protocol-ref", name: def.question },
    },
    steps: [step0, ...stepRest],
  });
}

import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { bindCase, scenario } from "../src/scenario.js";
import {
  SpecCompileError,
  ack,
  answer,
  childrenEnded,
  compile,
  contract,
  defineClass,
  fields,
  fromAnswer,
  guide,
  installation,
  message,
  openChild,
  protocol,
  protocolRef,
  role,
  step,
  t,
  type AnyTypeDef,
  type FieldSchemaMap,
  type JsonObject,
  type NonEmpty,
  type TypeSchema,
  type EvaluatorId,
  type StdEvaluatorId,
} from "../src/spec.js";
import {
  HOUR_MS,
  choiceKind,
  compileJudgmentFragment,
  customKind,
  defaultMissPolicy,
  judgmentOverrideProtocol,
  judgmentProtocol,
  ladder,
  missedAckProtocol,
  planProtocol,
  readingProtocol,
  stdBrief,
  verdictContract,
  withRungLabels,
} from "../src/std.js";
import { REPO_ROOT, admitWithTelar, runScenarioWithTelar } from "./telar-bin.js";

function canonicalize(value: unknown): string {
  if (value === null || typeof value !== "object") {
    return JSON.stringify(value);
  }
  if (Array.isArray(value)) {
    return `[${value.map(canonicalize).join(",")}]`;
  }
  const entries = Object.entries(value)
    .filter(([, v]) => v !== undefined)
    .toSorted(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${canonicalize(v)}`).join(",")}}`;
}

function sha256Hex(text: string): string {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

function fromWireSchema(wire: TypeSchema): AnyTypeDef {
  switch (wire.kind) {
    case "string":
      return t.string({
        nonEmpty: wire.nonEmpty,
        maxLength: wire.maxLength,
        brand: wire.brand,
        validator: wire.validator,
        description: wire.description,
        examples: wire.examples,
        audience: wire.audience,
      });
    case "number":
      return t.number({
        integer: wire.integer,
        min: wire.min,
        max: wire.max,
        exclusiveMin: wire.exclusiveMin,
        exclusiveMax: wire.exclusiveMax,
        brand: wire.brand,
        description: wire.description,
        examples: wire.examples,
        audience: wire.audience,
      });
    case "boolean":
      return t.boolean({ brand: wire.brand });
    case "literal":
      return t.literal(wire.value);
    case "enum":
      return t.enum(wire.values);
    case "array":
      return t.array(fromWireSchema(wire.item), { nonEmpty: wire.nonEmpty });
    case "struct": {
      const f: Record<string, AnyTypeDef | ReturnType<typeof t.optional>> = {};
      for (const [k, decl] of Object.entries(wire.fields)) {
        const inner = fromWireSchema(decl.schema);
        f[k] = decl.optional === true ? t.optional(inner) : inner;
      }
      return t.struct(f, { validator: wire.validator });
    }
    case "ref":
      return t.ref(wire.schema);
    case "union": {
      const variants: Record<string, FieldSchemaMap> = {};
      for (const [k, v] of Object.entries(wire.variants)) {
        if (v.kind === "struct") {
          const innerFields: Record<string, AnyTypeDef | ReturnType<typeof t.optional>> = {};
          for (const [fk, fdecl] of Object.entries(v.fields)) {
            const inner = fromWireSchema(fdecl.schema);
            innerFields[fk] = fdecl.optional === true ? t.optional(inner) : inner;
          }
          variants[k] = innerFields;
        }
      }
      return t.union(variants, { tag: wire.tag });
    }
    default: {
      const neverWire: never = wire;
      throw new Error(`Unsupported schema: ${String(neverWire)}`);
    }
  }
}

interface VectorFixture {
  readonly name: string;
  readonly runsInTelar: boolean;
  readonly input: {
    readonly question: string;
    readonly input: TypeSchema;
    readonly rationale: TypeSchema;
    readonly kind:
      | {
          readonly choice: {
            readonly options: NonEmpty<string>;
            readonly evidenceRequired?: boolean;
          };
        }
      | {
          readonly custom: {
            readonly fields: Readonly<
              Record<string, { readonly schema: TypeSchema; readonly optional?: true }>
            >;
            readonly outcomes: NonEmpty<string>;
            readonly record: readonly string[];
          };
        };
    readonly policy: {
      readonly evaluator: EvaluatorId | StdEvaluatorId;
      readonly params: JsonObject;
      readonly paramsSchema: TypeSchema;
    };
    readonly rungs: NonEmpty<{ readonly role: string; readonly label: string }>;
  };
  readonly protocolJcs: string;
  readonly protocolHash: string;
}

describe("telar/std judgment vector parity", () => {
  const raw: unknown = JSON.parse(
    readFileSync(
      join(REPO_ROOT, "docs", "design", "examples", "std-judgment-vectors.json"),
      "utf8",
    ),
  );
  const vectors: readonly VectorFixture[] =
    typeof raw === "object" && raw !== null && "vectors" in raw && Array.isArray(raw.vectors)
      ? (raw.vectors as readonly VectorFixture[])
      : [];

  it("matches every std-judgment-vectors.json fixture byte-for-byte and SHA-256 hash", () => {
    expect(vectors.length).toBe(3);
    for (const vec of vectors) {
      const roleCache = new Map<string, ReturnType<typeof role>>();
      const getRole = (name: string) => {
        const existing = roleCache.get(name);
        if (existing !== undefined) return existing;
        const created = role(name, { view: "all" });
        roleCache.set(name, created);
        return created;
      };

      const [r0, ...rRest] = vec.input.rungs;
      const rungs: NonEmpty<{ readonly role: ReturnType<typeof role>; readonly label: string }> = [
        { role: getRole(r0.role), label: r0.label },
        ...rRest.map((r) => ({ role: getRole(r.role), label: r.label })),
      ];

      const kind =
        "choice" in vec.input.kind
          ? choiceKind({
              options: vec.input.kind.choice.options,
              evidenceRequired: vec.input.kind.choice.evidenceRequired,
            })
          : customKind({
              fields: Object.fromEntries(
                Object.entries(vec.input.kind.custom.fields).map(([k, v]) => {
                  const inner = fromWireSchema(v.schema);
                  return [k, v.optional === true ? t.optional(inner) : inner];
                }),
              ),
              outcomes: vec.input.kind.custom.outcomes,
              record: vec.input.kind.custom.record,
            });

      const fragment = compileJudgmentFragment({
        question: vec.input.question,
        input: fromWireSchema(vec.input.input),
        kind,
        rungs,
        policy: {
          evaluator: vec.input.policy.evaluator,
          params: vec.input.policy.params,
          paramsSchema: fromWireSchema(vec.input.policy.paramsSchema),
        },
      });

      const jcs = canonicalize(fragment);
      expect(jcs, `JCS mismatch on ${vec.name}`).toBe(vec.protocolJcs);
      expect(sha256Hex(jcs), `SHA-256 mismatch on ${vec.name}`).toBe(vec.protocolHash);
    }
  });
});

describe("telar/std protocols (judgment + override, brief, ack, reading, plan)", () => {
  it("builds a complete installation using telar/std and admits it through the real telar binary", () => {
    const user = role("user", { view: "all" });
    const lead = role("lead", { view: "lineage" });
    const reviewer = withRungLabels(role("reviewer", { view: "blind" }), ["cheap"]);
    const architect = withRungLabels(role("architect", { view: "all" }), ["strong"]);
    const verifier = role("verifier", { view: "blind" });
    const gov = defineClass("gov", { authorized: [user] });

    const clarityLadder = ladder([{ role: reviewer, label: "cheap", threshold: 0.9 }], {
      role: architect,
      label: "strong",
    });

    const clarity = judgmentProtocol({
      question: "clarity",
      input: stdBrief,
      kind: choiceKind({ options: ["yes", "missing"], annotated: true }),
      ...clarityLadder,
    });

    const clarityOverride = judgmentOverrideProtocol({
      question: "clarity",
      outcomes: clarity.outcomes,
      rungs: clarityLadder.rungs,
    });
    expect(clarityOverride).toBeDefined();
    if (clarityOverride === undefined) return;

    const missedAck = missedAckProtocol({ responsible: lead });
    const askBriefPayload = contract("ask-brief-payload", { brief: stdBrief });
    const missRef = protocolRef("missed-ack");
    const askBrief = message("ask-brief", {
      payload: askBriefPayload,
      template: (p) => guide`${p.brief}`,
      ack: ack.read({ within: 4 * HOUR_MS, onMiss: defaultMissPolicy(missRef, lead) }),
    });

    const readingVerdict = verdictContract("reading-verdict", ["Ready", "Reopen"], {
      summary: t.string({ nonEmpty: true }),
    });
    const readingData = fields({
      reader: t.string({ nonEmpty: true }),
      head: t.string({ nonEmpty: true }),
      summary: t.optional(t.string({ nonEmpty: true })),
    });
    const reading = readingProtocol({
      name: "reading",
      data: readingData,
      finalStates: ["ready", "reopen"],
      readerField: readingData.reader,
      readers: [
        {
          role: architect,
          answerShape: readingVerdict,
          recordFields: [readingData.summary],
          verdictToState: { Ready: "ready", Reopen: "reopen" },
        },
        {
          role: verifier,
          answerShape: readingVerdict,
          recordFields: [readingData.summary],
          verdictToState: { Ready: "ready", Reopen: "reopen" },
        },
      ],
    });

    const ticketData = fields({ title: t.string({ nonEmpty: true }) });
    const ticket = protocol("ticket", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: ticketData,
      steps: [step("complete", { from: "open", to: "done" })],
    });
    const plan = planProtocol({
      name: "plan",
      planner: lead,
      itemProtocol: ticket,
    });

    const spec = compile(
      installation({
        name: "std-suite",
        roles: [user, lead, reviewer, architect, verifier],
        classes: [gov],
        root: plan,
        protocols: [plan, ticket, clarity.protocol, clarityOverride, missedAck, reading],
        messages: [askBrief],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );

    expect(spec.protocols["clarity"]?.final).toEqual(["settled-yes", "settled-missing"]);
    expect(spec.protocols["clarity-override"]?.predecessorProtocol).toBe("clarity");
    expect(spec.protocols["reading"]?.roleViews).toEqual({
      architect: { view: "blind" },
      verifier: { view: "blind" },
    });
    expect(spec.protocols["missed-ack"]?.states).toEqual(["open", "handling", "closed"]);
    expect(spec.protocols["plan"]?.children).toEqual(["ticket"]);
    expect(spec.messages["ask-brief"]?.template).toBe("{{brief}}");

    const admitted = admitWithTelar(spec);
    expect(JSON.parse(admitted.showJson)).toMatchObject({ format: "telar.status/2" });
  });

  it("annotates every leaf field of an annotated choice judgment answer and leaves unannotated cost unchanged", () => {
    const reviewer = withRungLabels(role("reviewer", { view: "blind" }), ["cheap"]);
    const user = withRungLabels(role("user", { view: "all" }), ["user"]);
    const gov = defineClass("gov", { authorized: [user] });
    const pol = ladder([{ role: reviewer, label: "cheap", threshold: 0.9 }], {
      role: user,
      label: "user",
    });

    const annotated = judgmentProtocol({
      question: "annotated-q",
      input: t.string({ nonEmpty: true }),
      kind: choiceKind({ options: ["yes", "no"], annotated: true }),
      ...pol,
    });
    const plain = judgmentProtocol({
      question: "plain-q",
      input: t.string({ nonEmpty: true }),
      kind: choiceKind({ options: ["yes", "no"] }),
      ...pol,
    });

    const spec = compile(
      installation({
        name: "annotated-check",
        roles: [reviewer, user],
        classes: [gov],
        root: annotated.protocol,
        protocols: [annotated.protocol, plain.protocol],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );

    const missing: string[] = [];
    const seen = new Set<string>();
    const walk = (node: TypeSchema, at: string): void => {
      if (
        node.kind === "string" ||
        node.kind === "number" ||
        node.kind === "boolean" ||
        node.kind === "enum"
      ) {
        if (!node.description || !node.audience) missing.push(at);
      } else if (node.kind === "array") {
        walk(node.item, `${at}[]`);
      } else if (node.kind === "struct") {
        for (const [k, f] of Object.entries(node.fields)) {
          if (k === "_tag") continue;
          walk(f.schema, `${at}.${k}`);
        }
      } else if (node.kind === "union") {
        for (const [k, v] of Object.entries(node.variants)) walk(v, `${at}<${k}>`);
      } else if (node.kind === "ref" && !seen.has(node.schema)) {
        seen.add(node.schema);
        const target = spec.schemas[node.schema];
        if (target !== undefined) walk(target, `${at}->${node.schema}`);
      }
    };

    const annotatedAnswer = spec.schemas["annotated-q-answer"];
    expect(annotatedAnswer).toBeDefined();
    if (annotatedAnswer !== undefined) walk(annotatedAnswer, "annotated-q-answer");
    expect(missing).toEqual([]);

    expect(spec.schemas["plain-q-answer"]).toMatchObject({
      kind: "struct",
      fields: {
        cost: { schema: { kind: "number", min: 0 } },
      },
    });
    const plainAnswer = spec.schemas["plain-q-answer"];
    if (plainAnswer?.kind === "struct") {
      const costField = plainAnswer.fields["cost"]?.schema;
      expect(costField?.kind).toBe("number");
      if (costField?.kind === "number") {
        expect(costField.description).toBeUndefined();
        expect(costField.audience).toBeUndefined();
      }
    }
  });

  it("admits extraData fields on judgmentProtocol cases and rejects reserved-field collisions", () => {
    const reviewer = withRungLabels(role("reviewer", { view: "blind" }), ["cheap"]);
    const user = withRungLabels(role("user", { view: "all" }), ["user"]);
    const gov = defineClass("gov", { authorized: [user] });
    const pol = ladder([{ role: reviewer, label: "cheap", threshold: 0.9 }], {
      role: user,
      label: "user",
    });

    const withExtra = judgmentProtocol({
      question: "routing-q",
      input: t.string({ nonEmpty: true }),
      extraData: {
        project: t.string({ nonEmpty: true }),
        priority: t.optional(t.int({ min: 1 })),
      },
      kind: choiceKind({ options: ["yes", "no"] }),
      ...pol,
    });

    const spec = compile(
      installation({
        name: "judgment-extra-data",
        roles: [reviewer, user],
        classes: [gov],
        root: withExtra.protocol,
        protocols: [withExtra.protocol],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );

    expect(spec.schemas["routing-q-data"]).toMatchObject({
      kind: "struct",
      fields: {
        project: { schema: { kind: "string", nonEmpty: true } },
        priority: { schema: { kind: "number", integer: true, min: 1 }, optional: true },
        input: { schema: { kind: "string", nonEmpty: true } },
        inputHash: { schema: { kind: "string", nonEmpty: true } },
      },
    });
    const admitted = admitWithTelar(spec);
    expect(JSON.parse(admitted.showJson)).toMatchObject({ format: "telar.status/2" });

    for (const reserved of [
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
    ]) {
      expect(() =>
        judgmentProtocol({
          question: "bad-extra",
          input: t.string({ nonEmpty: true }),
          extraData: { [reserved]: t.string({ nonEmpty: true }) },
          kind: choiceKind({ options: ["yes", "no"] }),
          ...pol,
        }),
      ).toThrow(SpecCompileError);
    }
  });

  it("opens a judgmentOverrideProtocol child from a non-final state and closes the parent after override ends", () => {
    const classifier = withRungLabels(role("classifier", { view: "lineage" }), ["fast"]);
    const owner = withRungLabels(role("owner", { view: "all" }), ["final"]);
    const ops = defineClass("ops", { authorized: [owner] });
    const policy = ladder([{ role: classifier, label: "fast", threshold: 0.85 }], {
      role: owner,
      label: "final",
    });

    const splitJudgment = judgmentProtocol({
      question: "split-change",
      questionVersion: "1",
      input: t.struct({ summary: t.string({ nonEmpty: true }) }),
      kind: choiceKind({ options: ["one", "split"] }),
      ...policy,
    });

    const splitOverride = judgmentOverrideProtocol({
      question: "split-change",
      outcomes: ["one", "split"],
      rungs: policy.rungs,
    });
    expect(splitOverride).toBeDefined();
    if (splitOverride === undefined) return;

    const dispute = contract("dispute-split", { judgment: t.string({ nonEmpty: true }) });
    const reviewData = fields({ summary: t.string({ nonEmpty: true }) });

    const splitReview = protocol("split-review", {
      data: reviewData,
      states: ["settled", "overriding", "done"],
      start: "settled",
      final: ["done"],
      steps: [
        step("open-override", {
          from: "settled",
          to: "overriding",
          needs: [answer(owner, dispute)],
          then: [
            openChild(splitOverride, { for: owner, data: { judgment: fromAnswer("judgment") } }),
          ],
        }),
        step("finish-override", {
          from: "overriding",
          to: "done",
          needs: [childrenEnded({ protocol: splitOverride, allowEmpty: false })],
        }),
      ],
    });

    const spec = compile(
      installation({
        name: "split-override-flow",
        roles: [classifier, owner],
        classes: [ops],
        root: splitReview,
        protocols: [splitReview, splitJudgment.protocol, splitOverride],
        roster: {
          seating: {},
          bindings: { owner: { by: "all" } },
          caps: {},
          grants: {},
        },
      }),
    );

    const sc = scenario({
      id: "std/judgment-override-child",
      title: "a non-final parent opens a judgment override child and closes once it ends",
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$j", {
        protocol: splitJudgment.protocol,
        data: {
          question: "split-change",
          questionVersion: "1",
          outcomes: ["one", "split"],
          input: { summary: "Refactor parser" },
        },
      })
      .open("$r", { protocol: splitReview, data: { summary: "Refactor parser" } })
      .bindSeat("$fast", {
        binding: "case",
        role: classifier,
        case: "$j",
        labels: { rung: "fast" },
      })
      .bindSeat("$final", { binding: "all", role: owner, labels: { rung: "final" } })
      .answer(
        {
          case: "$j",
          seat: "$fast",
          payload: {
            option: "one",
            probability: 0.95,
            cost: 0.01,
            rationale: "Single cohesive module",
          },
        },
        { expect: { states: { $j: "settled-one" }, data: { $j: { settledRungIndex: 0 } } } },
      )
      .answer(
        { case: "$r", seat: "$final", payload: { judgment: "$j" } },
        {
          bind: { $ov: bindCase(splitOverride) },
          expect: {
            states: { $r: "overriding", $ov: "overriding-0" },
            phases: { $r: "open", $ov: "open" },
          },
        },
      )
      .answer(
        {
          case: "$ov",
          seat: "$final",
          payload: { option: "split", rationale: "Touches two independent crates" },
        },
        {
          expect: {
            states: { $ov: "overridden", $r: "done" },
            phases: { $ov: "closed", $r: "closed" },
            data: { $ov: { option: "split" } },
          },
        },
      )
      .build();

    expect(runScenarioWithTelar(sc)).toContain("PASS");
  });
});

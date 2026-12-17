import { createHash } from "node:crypto";
import { describe, expect, it } from "vitest";
import {
  bindCase,
  bindMessage,
  casesHashOf,
  checkGateHappyPath,
  refusalPreservesState,
  scenario,
  stepById,
  stepIdOf,
  type TelarScenarioV1,
} from "../src/scenario.js";
import {
  ack,
  answer,
  check,
  compile,
  contract,
  defineClass,
  emit,
  fields,
  guide,
  installation,
  message,
  protocol,
  role,
  step,
  t,
  type JsonValue,
} from "../src/spec.js";
import {
  choiceKind,
  defaultMissPolicy,
  engineeringText,
  judgmentProtocol,
  ladder,
  missedAckProtocol,
  withRungLabels,
} from "../src/std.js";
import { assertJsonValue } from "../src/values.js";
import { runScenarioWithTelar } from "./telar-bin.js";

function isJsonArray(value: JsonValue): value is readonly JsonValue[] {
  return Array.isArray(value);
}

function canonicalJcs(value: JsonValue): string {
  if (value === null || typeof value === "boolean" || typeof value === "number") {
    return JSON.stringify(value);
  }
  if (typeof value === "string") {
    return JSON.stringify(value);
  }
  if (isJsonArray(value)) {
    return `[${value.map(canonicalJcs).join(",")}]`;
  }
  const keys = Object.keys(value).toSorted();
  return `{${keys
    .map((k) => {
      const v = value[k];
      return v === undefined ? undefined : `${JSON.stringify(k)}:${canonicalJcs(v)}`;
    })
    .filter((pair): pair is string => pair !== undefined)
    .join(",")}}`;
}

const reviewerBase = role("reviewer", { view: "blind" });
const architectBase = role("architect", { view: "all" });
const userBase = role("user", { view: "all" });

const releaseInput = t.struct({ head: t.string({ nonEmpty: true }) });
const releaseLadder = ladder(
  [
    { role: reviewerBase, label: "cheap", threshold: 0.9 },
    { role: architectBase, label: "strong", threshold: 0.8 },
  ],
  { role: userBase, label: "user" },
);

const releaseReady = judgmentProtocol({
  question: "release-ready",
  questionVersion: "1",
  input: releaseInput,
  rationale: engineeringText(),
  kind: choiceKind({ options: ["ready", "not-ready"] }),
  rungs: releaseLadder.rungs,
  policy: releaseLadder.policy,
});

const reviewer = withRungLabels(reviewerBase, ["cheap"]);
const architect = withRungLabels(architectBase, ["strong"]);
const user = withRungLabels(userBase, ["user"]);
const ops = defineClass("ops", { authorized: [user] });

const judgmentSpec = compile(
  installation({
    name: "guild-judgments-pack-port",
    roles: [reviewer, architect, user],
    classes: [ops],
    root: releaseReady.protocol,
    protocols: [releaseReady.protocol],
    roster: {
      seating: {},
      bindings: { architect: { by: "all" }, user: { by: "all" } },
      caps: {},
      grants: {},
    },
  }),
);

describe("casesHashOf", () => {
  it("uses the current inline cases and omits only top-level rules and roster", () => {
    const { roster: _roster, rules: _rules, ...cases } = judgmentSpec;
    const canonical = canonicalJcs(assertJsonValue(cases, "cases"));
    const expected = createHash("sha256").update(canonical).digest("hex");
    expect(casesHashOf(judgmentSpec)).toBe(expected);
    expect(
      casesHashOf({
        ...judgmentSpec,
        rules: { flag: true },
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    ).toBe(expected);
    expect(casesHashOf({ ...judgmentSpec, name: "another" })).not.toBe(expected);
    expect(() => casesHashOf("./spec.json")).toThrow("inline spec");
  });

  it("matches UTF-8 SHA-256 across padding and block boundaries", () => {
    for (let i = 0; i < 65; i++) {
      const name = "é漢🙂" + "a".repeat(i);
      const spec = { ...judgmentSpec, name };
      const { roster: _roster, rules: _rules, ...cases } = spec;
      const canonical = canonicalJcs(assertJsonValue(cases, "cases"));
      expect(casesHashOf(spec)).toBe(createHash("sha256").update(canonical).digest("hex"));
    }
  });
});

const RELEASE_INPUT = { head: "4f2a9c1" } as const;
const RELEASE_INPUT_HASH = createHash("sha256")
  .update(canonicalJcs(RELEASE_INPUT), "utf8")
  .digest("hex");
const ANSWER_SHAPE = "release-ready-answer";

const judgmentOpenData = {
  question: "release-ready",
  questionVersion: "1",
  outcomes: ["ready", "not-ready"],
  input: RELEASE_INPUT,
} as const;

const rungAnswer = (option: string, probability: number, cost: number) => ({
  option,
  probability,
  cost,
  rationale: "Checked the diff against the order",
});

function ladderBase(id: string, title: string, story: string) {
  return scenario({
    id,
    title,
    stories: [story],
    spec: judgmentSpec,
    world: { clockStart: "2026-01-01T00:00:00Z" },
  })
    .open("$j", { protocol: releaseReady.protocol, data: judgmentOpenData })
    .bindSeat("$cheap", {
      binding: "case",
      role: reviewer,
      case: "$j",
      labels: { rung: "cheap" },
    })
    .bindSeat("$strong", { binding: "all", role: architect, labels: { rung: "strong" } })
    .bindSeat(
      "$user",
      { binding: "all", role: user, labels: { rung: "user" } },
      {
        expect: {
          seatDebts: {
            $cheap: [{ case: "$j", shape: ANSWER_SHAPE }],
            $strong: [],
            $user: [],
          },
        },
      },
    );
}

const recordFact = (
  seatAlias: "$cheap" | "$strong",
  rung: number,
  option: string,
  probability: number,
  cost: number,
) => ({
  kind: "case-data-recorded",
  case: "$j" as const,
  field: "answers",
  mode: "append",
  value: {
    question: "release-ready",
    questionVersion: "1",
    inputHash: RELEASE_INPUT_HASH,
    seat: seatAlias,
    rung,
    option,
    probability,
    cost,
  },
});

function buildGuildJudgmentsPack(): readonly TelarScenarioV1[] {
  const story33Climbs = ladderBase(
    "guild/story-33-ladder-climbs",
    "Story 33: an unsure classifier escalates and the strong rung settles before the User",
    "story-33",
  )
    .answer(
      { case: "$j", seat: "$cheap", payload: rungAnswer("ready", 0.6, 0.001) },
      {
        id: "cheap-unsure",
        expect: {
          states: { $j: "asking-1" },
          seatDebts: { $cheap: [], $strong: [{ case: "$j", shape: ANSWER_SHAPE }], $user: [] },
        },
      },
    )
    .answer(
      { case: "$j", seat: "$strong", payload: rungAnswer("not-ready", 0.85, 0.04) },
      {
        id: "strong-settles",
        expect: {
          states: { $j: "settled-not-ready" },
          phases: { $j: "closed" },
          data: { $j: { settled: "not-ready", settledRungIndex: 1 } },
          seatDebts: { $strong: [], $user: [] },
        },
      },
    )
    .build();

  const story33StopsCheap = ladderBase(
    "guild/story-33-ladder-stops-at-cheap-rung",
    "Story 33: a confident classifier settles at the cheap rung and nobody above it owes",
    "story-33",
  )
    .answer(
      { case: "$j", seat: "$cheap", payload: rungAnswer("ready", 0.95, 0.001) },
      {
        expect: {
          states: { $j: "settled-ready" },
          phases: { $j: "closed" },
          data: { $j: { settled: "ready", settledRungIndex: 0 } },
          seatDebts: { $strong: [], $user: [] },
        },
      },
    )
    .build();

  const story33UnlabelledSeat = ladderBase(
    "guild/story-33-unlabelled-seat-refused",
    "Story 33: a seat of the rung's role without the rung's label cannot answer it",
    "story-33",
  )
    .bindSeat("$other", { binding: "case", role: reviewer, case: "$j" })
    .answer(
      { case: "$j", seat: "$other", payload: rungAnswer("ready", 0.95, 0.001) },
      { expect: { result: { ok: false, code: "WRONG_SEAT_LABEL" }, states: { $j: "asking-0" } } },
    )
    .answer(
      { case: "$j", seat: "$cheap", payload: rungAnswer("ready", 0.95, 0.001) },
      { expect: { states: { $j: "settled-ready" } } },
    )
    .build();

  const story32AnswerFacts = ladderBase(
    "guild/story-32-answer-fact-fields",
    "Story 32: each rung answer is a fact naming the question, its version, the input and the seat",
    "story-32",
  )
    .openUnbound(
      {
        protocol: releaseReady.protocol,
        data: { ...judgmentOpenData, input: 7 },
      },
      { expect: { result: { ok: false, code: "INVALID_CASE_DATA" } } },
    )
    .answer(
      { case: "$j", seat: "$cheap", payload: rungAnswer("ready", 1.2, 0.001) },
      {
        expect: {
          result: {
            ok: false,
            code: "INVALID_ANSWER_SHAPE",
            fields: [{ path: "/probability", code: "out-of-range" }],
          },
          states: { $j: "asking-0" },
        },
      },
    )
    .answer(
      {
        case: "$j",
        seat: "$cheap",
        payload: { ...rungAnswer("ready", 0.6, 0.001), rationale: "x".repeat(2001) },
      },
      {
        expect: {
          result: {
            ok: false,
            code: "INVALID_ANSWER_SHAPE",
            fields: [{ path: "/rationale", code: "too-long" }],
          },
          states: { $j: "asking-0" },
        },
      },
    )
    .answer(
      { case: "$j", seat: "$cheap", payload: rungAnswer("ready", 0.6, 0.001) },
      {
        expect: {
          trail: { scope: "step", contains: [recordFact("$cheap", 0, "ready", 0.6, 0.001)] },
        },
      },
    )
    .answer(
      { case: "$j", seat: "$strong", payload: rungAnswer("ready", 0.85, 0.04) },
      {
        expect: {
          states: { $j: "settled-ready" },
          trail: { scope: "step", contains: [recordFact("$strong", 1, "ready", 0.85, 0.04)] },
        },
      },
    )
    .build();

  return [story33Climbs, story33StopsCheap, story33UnlabelledSeat, story32AnswerFacts];
}

describe("telar/scenario guild judgments pack port + templates on real telar binary", () => {
  it("runs all 4 ported guild judgment scenarios and replays their trails", () => {
    const pack = buildGuildJudgmentsPack();
    expect(pack).toHaveLength(4);
    const climbs = pack[0];
    expect(climbs).toBeDefined();
    if (climbs !== undefined) {
      expect(stepIdOf(stepById(climbs, "strong-settles"))).toBe("strong-settles");
    }

    for (const sc of pack) {
      expect(runScenarioWithTelar(sc)).toContain("replay ok");
    }
  });

  it("runs ack two-misses + missed-ack escalation using telar/std and telar/scenario", () => {
    const writer = role("writer", { view: "all" });
    const lead = role("lead", { view: "all" });
    const chief = role("chief", { view: "all" });
    const gov = defineClass("ops", { authorized: [chief] });
    const empty = contract("empty", {});
    const missed = missedAckProtocol({ responsible: chief });
    const askMsg = message("ask", {
      payload: empty,
      template: () => guide`please review`,
      ack: ack.read({ within: 1000, onMiss: defaultMissPolicy(missed, chief) }),
    });
    const work = protocol("work", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: empty,
      steps: [
        step("send", {
          from: "open",
          to: "done",
          needs: [answer(writer, empty)],
          then: [emit(askMsg, { to: lead, payload: {} })],
        }),
      ],
    });
    const ackSpec = installation({
      name: "ack-two-misses-port",
      roles: [writer, lead, chief],
      classes: [gov],
      root: work,
      protocols: [work, missed],
      messages: [askMsg],
      roster: {
        seating: {},
        bindings: { writer: { by: "all" }, lead: { by: "all" } },
        caps: {},
        grants: {},
      },
    });

    const sc = scenario({
      id: "std/ack-two-misses",
      title: "std default miss policy redelivers, opens missed-ack, then stays silent",
      spec: ackSpec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$c", { protocol: work, data: {} })
      .bindSeat("$w", { binding: "all", role: writer })
      .bindSeat("$l", { binding: "all", role: lead })
      .answer(
        { case: "$c", seat: "$w", payload: {} },
        { bind: { $m1: bindMessage(askMsg, { case: "$c" }) } },
      )
      .clock(
        { advanceMs: 1001 },
        {
          expect: {
            trail: {
              sequence: [
                { kind: "clock-advanced" },
                { kind: "ack-missed", message: "$m1", attempt: 1, action: "redeliver" },
                { kind: "message-delivered", message: "$m1", seat_id: "$l", attempt: 2 },
              ],
            },
          },
        },
      )
      .clock(
        { advanceMs: 1001 },
        {
          bind: { $esc: bindCase(missed) },
          expect: {
            trail: {
              sequence: [
                { kind: "ack-missed", message: "$m1", attempt: 2, action: "open" },
                { kind: "case-opened", protocol: "missed-ack", for_role: "chief" },
              ],
            },
            data: { $esc: { message: "$m1", messageKind: "ask", toRole: "lead" } },
            debts: { $c: {} },
          },
        },
      )
      .clock(
        { advanceMs: 60_000 },
        {
          expect: {
            trail: {
              scope: "all",
              counts: [
                { match: { kind: "ack-missed" }, equals: 2 },
                { match: { kind: "case-opened", protocol: "missed-ack" }, equals: 1 },
              ],
              absent: [{ kind: "ack-missed", attempt: 3 }],
            },
          },
        },
      )
      .build();

    runScenarioWithTelar(sc);
  });

  it("runs checkGateHappyPath and refusalPreservesState templates on real telar binary", () => {
    const owner = role("owner", { view: "all" });
    const specChange = defineClass("spec-change", { authorized: [owner] });
    const version = t.string({ nonEmpty: true, brand: "ReleaseVersion" });
    const releaseFields = fields({ version });
    const checkInput = contract("version-input", { version });
    const ciGreen = check("release.ci-green", { input: checkInput });
    const healthOk = check("release.health-ok", { input: checkInput });
    const release = protocol("release", {
      states: ["boarded", "verified", "released"],
      start: "boarded",
      final: ["released"],
      data: releaseFields,
      steps: [
        step("verify", {
          from: "boarded",
          to: "verified",
          needs: [ciGreen({ version: releaseFields.version })],
        }),
        step("ship", {
          from: "verified",
          to: "released",
          needs: [healthOk({ version: releaseFields.version })],
        }),
      ],
    });
    const releaseInstall = installation({
      name: "check-gated-release",
      roles: [owner],
      classes: [specChange],
      root: release,
      protocols: [release],
      roster: { seating: {}, caps: {}, grants: {} },
    });

    const happy = checkGateHappyPath({
      id: "templates/check-gate-happy",
      title: "check-gated happy path template",
      spec: releaseInstall,
      protocol: release,
      openData: { version: "1.0.0" },
      startState: "boarded",
      checks: [
        { check: ciGreen, args: { version: "1.0.0" }, nextState: "verified", advanceMs: 5000 },
        { check: healthOk, args: { version: "1.0.0" }, nextState: "released" },
      ],
    });

    const refusal = refusalPreservesState({
      id: "templates/refusal-preserves-state",
      title: "refusal template rejects invalid open data and leaves trail clean",
      spec: releaseInstall,
      protocol: release,
      invalidData: { version: 123 },
      expectedCode: "INVALID_CASE_DATA",
      reasonContains: "version",
      validData: { version: "1.0.0" },
      startState: "boarded",
    });

    runScenarioWithTelar(happy);
    runScenarioWithTelar(refusal);
  });
});

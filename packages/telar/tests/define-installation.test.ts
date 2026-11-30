import { describe, expect, it } from "vitest";
import { scenario } from "../src/scenario.js";
import {
  type InstallationTest,
  EvaluatorError,
  answer,
  contract,
  defineClass,
  defineEvaluator,
  defineInstallation,
  defineQuery,
  engine,
  fields,
  fromAnswer,
  installation,
  protocol,
  role,
  set,
  step,
  t,
} from "../src/spec.js";

const reviewer = role("reviewer", { view: "all" });
const ops = defineClass("ops", { authorized: [reviewer] });
const decision = contract("decision", {
  approved: t.boolean(),
  note: t.string({ nonEmpty: true }),
});
const requestData = fields({
  title: t.string({ nonEmpty: true }),
  note: engine(t.optional(t.string({ nonEmpty: true }))),
});
const request = protocol("request", {
  data: requestData,
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("decide", {
      from: "open",
      to: "done",
      needs: [answer(reviewer, decision)],
      then: [set(requestData.note, fromAnswer("note"))],
    }),
  ],
});

const oneCase = defineQuery({
  name: "one-case",
  sql: "SELECT 1 AS n",
  row: { "~standard": { version: 1, vendor: "test", validate: (value: unknown) => ({ value }) } },
});

describe("defineInstallation", () => {
  it("types a test that must fail apart from one with proofs", () => {
    const spec = installation({
      name: "demo",
      governedBy: ops,
      roles: [reviewer],
      classes: [ops],
      root: request,
      protocols: [request],
      roster: { seating: {}, caps: {}, grants: {} },
    });
    const stuck = scenario({ id: "demo/stuck", title: "never decided", spec })
      .open("$r", { protocol: request, data: { title: "Ship" } })
      .build();
    const mutant: InstallationTest = { scenario: stuck, failsWith: "expected state done" };
    // @ts-expect-error a test that must fail takes no proofs
    const both: InstallationTest = { scenario: stuck, failsWith: "x", proofs: [] };
    expect([mutant.failsWith, both.scenario.id]).toEqual(["expected state done", "demo/stuck"]);
  });

  it("produces declare, config, and call without rebuilding spec twice", () => {
    let specBuilds = 0;
    const demo = defineInstallation({
      name: "demo",
      queries: [oneCase],
      config: (settings: { readonly name: string; readonly label?: string }) => ({
        name: settings.name,
        label: settings.label ?? "default",
      }),
      admit: (cfg) =>
        cfg.label === "forbidden"
          ? [{ path: "label", message: "forbidden label", fix: "pick another label" }]
          : [],
      spec: ({ name }) => {
        specBuilds += 1;
        return installation({
          name,
          governedBy: ops,
          roles: [reviewer],
          classes: [ops],
          root: request,
          protocols: [request],
          roster: { seating: {}, caps: {}, grants: {} },
        });
      },
      pack: (_cfg, spec) => [
        scenario({
          id: "demo/ok",
          title: "request decided",
          stories: ["story-1"],
          spec,
          world: { clockStart: "2026-01-01T00:00:00Z" },
        })
          .open("$r", { protocol: request, data: { title: "Ship" } })
          .bindSeat("$rev", { binding: "case", role: reviewer, case: "$r" })
          .answer({ case: "$r", seat: "$rev", payload: { approved: true, note: "Go" } })
          .build(),
      ],
      test: (_cfg, spec) => [
        {
          scenario: scenario({ id: "demo/test", title: "opens", spec })
            .open("$r", { protocol: request, data: { title: "Ship" } })
            .build(),
          proofs: [{ query: oneCase, rows: [{ n: 1 }] }],
        },
      ],
      evaluators: [
        defineEvaluator({
          id: "demo/evaluator/ok/1",
          evaluate: (args) => {
            if (!("ok" in args)) throw new EvaluatorError("INVALID_INPUT", "missing ok flag");
            return { holds: args["ok"] === true };
          },
        }),
      ],
    });

    expect(demo.declare).toEqual({
      type: "declare",
      v: 1,
      name: "demo",
      capabilities: [],
      opens: [],
      fills: ["evaluator:demo/evaluator/ok/1"],
      wraps: [],
    });

    const cfg = demo.config({ name: "my-team" });
    expect(cfg.name).toBe("my-team");
    expect(cfg.label).toBe("default");
    expect(cfg.spec.format).toBe("telar.spec/1");
    expect(specBuilds).toBe(1);

    expect(
      demo.call({ type: "call", id: "1", point: "install:admit", args: { config: cfg } }),
    ).toEqual({
      type: "answer",
      id: "1",
      value: [],
    });
    expect(
      demo.call({
        type: "call",
        id: "2",
        point: "install:admit",
        args: { config: { name: "my-team", label: "forbidden" } },
      }),
    ).toEqual({
      type: "answer",
      id: "2",
      value: [{ path: "label", message: "forbidden label", fix: "pick another label" }],
    });

    const specReply = demo.call({
      type: "call",
      id: "3",
      point: "install:spec",
      args: { config: cfg },
    });
    expect(specReply).toEqual({ type: "answer", id: "3", value: cfg.spec });
    expect(specBuilds).toBe(1);

    const packReply = demo.call({
      type: "call",
      id: "4",
      point: "install:pack",
      args: { config: cfg },
    });
    expect(packReply.type).toBe("answer");
    expect(specBuilds).toBe(1);

    const testReply = demo.call({
      type: "call",
      id: "4t",
      point: "install:test",
      args: { config: cfg },
    });
    expect(testReply).toMatchObject({
      type: "answer",
      id: "4t",
      value: [
        {
          scenario: { id: "demo/test", spec: cfg.spec },
          proofs: [{ query: "one-case", sql: "SELECT 1 AS n", params: {}, rows: [{ n: 1 }] }],
        },
      ],
    });
    expect(specBuilds).toBe(1);

    expect(
      demo.call({
        type: "call",
        id: "5",
        point: "evaluator:demo/evaluator/ok/1",
        args: { ok: true },
      }),
    ).toEqual({
      type: "answer",
      id: "5",
      value: { holds: true },
    });
    expect(
      demo.call({ type: "call", id: "6", point: "evaluator:demo/evaluator/ok/1", args: {} }),
    ).toEqual({
      type: "error",
      id: "6",
      code: "INVALID_INPUT",
      message: "missing ok flag",
    });
    expect(
      demo.call({ type: "call", id: "7", point: "evaluator:demo/evaluator/missing/1", args: {} }),
    ).toEqual({
      type: "error",
      id: "7",
      code: "UNKNOWN_EVALUATOR",
      message: 'no declared evaluator named "demo/evaluator/missing/1"',
    });
    expect(
      demo.call({ type: "call", id: "8", point: "evaluator:demo/evaluator/ok/1", wrap: true }),
    ).toEqual({
      type: "error",
      id: "8",
      code: "UNSUPPORTED_WRAP",
      message: "wrap calls are not supported",
    });
    expect(demo.call({ type: "ping", id: "9" })).toEqual({
      type: "error",
      id: "9",
      code: "UNEXPECTED_FRAME",
      message: "Expected call frame, got ping",
    });
  });

  it("reserves built-in std query names in defineQuery", () => {
    const anyRow = {
      "~standard": {
        version: 1 as const,
        vendor: "test",
        validate: (value: unknown) => ({ value }),
      },
    };
    for (const reserved of ["cases", "case-story"]) {
      expect(() => defineQuery({ name: reserved, sql: "SELECT 1", row: anyRow })).toThrow(
        /reserved for a built-in telar std query/,
      );
    }
  });
});

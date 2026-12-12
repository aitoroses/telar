import { describe, expect, it } from "vitest";
import { scenario } from "../src/scenario.js";
import {
  type CheckWarnPowers,
  type CheckWarning,
  type InstallationTest,
  EvaluatorError,
  PluginCallError,
  QueryError,
  answer,
  contract,
  defineClass,
  defineEvaluator,
  defineInstallation,
  defineQuery,
  defineView,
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

const oneCase = defineView({
  name: "one-case",
  summary: "Count one case",
  sql: "SELECT 'one' AS id, 1 AS n",
  row: { "~standard": { version: 1, vendor: "test", validate: (value: unknown) => ({ value }) } },
  columns: { id: "id", n: "count" },
  show: ["id", "n"],
});

function buildSpec(name: string) {
  return installation({
    name,
    roles: [reviewer],
    classes: [ops],
    root: request,
    protocols: [request],
    roster: { seating: {}, caps: {}, grants: {} },
  });
}

describe("defineInstallation", () => {
  it("types a test that must fail apart from one with proofs", () => {
    const spec = installation({
      name: "demo",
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
      views: [oneCase],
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
          proofs: [{ view: oneCase, rows: [{ id: "one", n: 1 }] }],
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
      fills: ["surface:inbox", "surface:attach", "evaluator:demo/evaluator/ok/1"],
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
          proofs: [
            {
              view: "one-case",
              sql: "SELECT 'one' AS id, 1 AS n",
              params: {},
              rows: [{ id: "one", n: 1 }],
            },
          ],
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

  it("streams install:test one scenario at a time over arrays and generators", () => {
    const pulled: string[] = [];

    const fromArray = defineInstallation({
      name: "arr",
      views: [oneCase],
      spec: ({ name }) => buildSpec(name),
      test: (_cfg, spec) => [
        {
          scenario: scenario({ id: "arr/1", title: "first", spec })
            .open("$r", { protocol: request, data: { title: "One" } })
            .build(),
          proofs: [{ view: oneCase, rows: [{ id: "one", n: 1 }] }],
        },
        {
          scenario: scenario({ id: "arr/2", title: "second", spec })
            .open("$r", { protocol: request, data: { title: "Two" } })
            .build(),
        },
      ],
    });
    const arrCfg = fromArray.config({ name: "arr" });

    expect(
      fromArray.call({ type: "call", id: "n0", point: "install:test", args: { next: true } }),
    ).toEqual({
      type: "error",
      id: "n0",
      code: "INVALID_INPUT",
      message: "install:test next called without an active stream",
    });

    const a1 = fromArray.call({
      type: "call",
      id: "a1",
      point: "install:test",
      args: { config: arrCfg, stream: true },
    });
    expect(a1).toMatchObject({
      type: "answer",
      id: "a1",
      value: {
        done: false,
        test: {
          scenario: { id: "arr/1" },
          proofs: [
            {
              view: "one-case",
              sql: "SELECT 'one' AS id, 1 AS n",
              params: {},
              rows: [{ id: "one", n: 1 }],
            },
          ],
        },
      },
    });
    const a2 = fromArray.call({
      type: "call",
      id: "a2",
      point: "install:test",
      args: { next: true },
    });
    expect(a2).toMatchObject({
      type: "answer",
      id: "a2",
      value: { done: false, test: { scenario: { id: "arr/2" } } },
    });
    expect(
      fromArray.call({ type: "call", id: "a3", point: "install:test", args: { next: true } }),
    ).toEqual({
      type: "answer",
      id: "a3",
      value: { done: true },
    });
    expect(
      fromArray.call({ type: "call", id: "a4", point: "install:test", args: { next: true } }),
    ).toEqual({
      type: "error",
      id: "a4",
      code: "INVALID_INPUT",
      message: "install:test next called without an active stream",
    });

    const fromGen = defineInstallation({
      name: "gen",
      spec: ({ name }) => buildSpec(name),
      test: function* (_cfg, spec): Iterable<InstallationTest> {
        pulled.push("g1");
        yield {
          scenario: scenario({ id: "gen/1", title: "one", spec })
            .open("$r", { protocol: request, data: { title: "One" } })
            .build(),
        };
        pulled.push("g2");
        yield {
          scenario: scenario({ id: "gen/2", title: "two", spec })
            .open("$r", { protocol: request, data: { title: "Two" } })
            .build(),
        };
      },
    });
    const genCfg = fromGen.config({ name: "gen" });

    expect(
      fromGen.call({
        type: "call",
        id: "g1",
        point: "install:test",
        args: { config: genCfg, stream: true },
      }),
    ).toMatchObject({
      type: "answer",
      id: "g1",
      value: { done: false, test: { scenario: { id: "gen/1" } } },
    });
    expect(pulled).toEqual(["g1"]);
    expect(
      fromGen.call({ type: "call", id: "g2", point: "install:test", args: { next: true } }),
    ).toMatchObject({
      type: "answer",
      id: "g2",
      value: { done: false, test: { scenario: { id: "gen/2" } } },
    });
    expect(pulled).toEqual(["g1", "g2"]);
    expect(
      fromGen.call({ type: "call", id: "g3", point: "install:test", args: { next: true } }),
    ).toEqual({
      type: "answer",
      id: "g3",
      value: { done: true },
    });

    const oneShot = fromGen.call({
      type: "call",
      id: "g-all",
      point: "install:test",
      args: { config: genCfg },
    });
    expect(oneShot).toMatchObject({
      type: "answer",
      id: "g-all",
      value: [{ scenario: { id: "gen/1" } }, { scenario: { id: "gen/2" } }],
    });
  });

  it("handles empty generator and clears stream on mid-stream throw", () => {
    const empty = defineInstallation({
      name: "empty",
      spec: ({ name }) => buildSpec(name),
      test: function* (): Iterable<InstallationTest> {},
    });
    const emptyCfg = empty.config({ name: "empty" });
    expect(
      empty.call({
        type: "call",
        id: "e1",
        point: "install:test",
        args: { config: emptyCfg, stream: true },
      }),
    ).toEqual({
      type: "answer",
      id: "e1",
      value: { done: true },
    });

    const throwing = defineInstallation({
      name: "boom",
      spec: ({ name }) => buildSpec(name),
      test: function* (_cfg, spec): Iterable<InstallationTest> {
        yield {
          scenario: scenario({ id: "boom/1", title: "one", spec })
            .open("$r", { protocol: request, data: { title: "One" } })
            .build(),
        };
        throw new Error("mid-stream failure");
      },
    });
    const boomCfg = throwing.config({ name: "boom" });
    expect(
      throwing.call({
        type: "call",
        id: "b1",
        point: "install:test",
        args: { config: boomCfg, stream: true },
      }),
    ).toMatchObject({
      type: "answer",
      id: "b1",
      value: { done: false, test: { scenario: { id: "boom/1" } } },
    });
    expect(
      throwing.call({ type: "call", id: "b2", point: "install:test", args: { next: true } }),
    ).toEqual({
      type: "error",
      id: "b2",
      code: "HANDLER_ERROR",
      message: "mid-stream failure",
    });
    expect(
      throwing.call({ type: "call", id: "b3", point: "install:test", args: { next: true } }),
    ).toEqual({
      type: "error",
      id: "b3",
      code: "INVALID_INPUT",
      message: "install:test next called without an active stream",
    });
  });

  it("supports deprecated queries beside views while keeping install:views scoped to views", () => {
    const rowSchema = {
      "~standard": {
        version: 1 as const,
        vendor: "test",
        validate: (v: unknown) => {
          const n: unknown = typeof v === "object" && v !== null ? Reflect.get(v, "n") : undefined;
          return typeof n === "number" ? { value: { n } } : { issues: [{ message: "expected n" }] };
        },
      },
    };
    const modernView = defineView({
      name: "modern-view",
      summary: "Modern view",
      sql: "SELECT 1 AS n",
      row: rowSchema,
      columns: { n: "id" },
      show: ["n"],
    });
    const legacyQuery = defineQuery({
      name: "legacy-count",
      sql: "SELECT 2 AS n",
      row: rowSchema,
    });
    const compat = defineInstallation({
      name: "compat",
      spec: ({ name }) => buildSpec(name),
      views: [modernView],
      queries: [legacyQuery],
      test: (_cfg, spec) => [
        {
          scenario: scenario({ id: "compat/1", title: "legacy proof", spec })
            .open("$r", { protocol: request, data: { title: "One" } })
            .build(),
          proofs: [{ query: legacyQuery, rows: [{ n: 2 }] }],
        },
      ],
    });
    const viewsReply = compat.call({ type: "call", id: "v", point: "install:views", args: {} });
    expect(viewsReply).toMatchObject({
      type: "answer",
      id: "v",
      value: { views: [{ name: "modern-view" }], problems: [] },
    });
    expect(
      compat.call({
        type: "call",
        id: "q",
        point: "install:query",
        args: { name: "legacy-count", args: [] },
      }),
    ).toMatchObject({
      type: "answer",
      id: "q",
      value: { ok: true, sql: "SELECT 2 AS n", params: {}, meta: { name: "legacy-count" } },
    });
    expect(
      compat.call({
        type: "call",
        id: "qr",
        point: "install:query-rows",
        args: { name: "legacy-count", rows: [{ n: 2 }] },
      }),
    ).toEqual({ type: "answer", id: "qr", value: [{ n: 2 }] });
    expect(
      compat.call({
        type: "call",
        id: "qbad",
        point: "install:query-rows",
        args: { name: "legacy-count", rows: [{ n: "bad" }] },
      }),
    ).toMatchObject({ type: "error", id: "qbad", code: "ROW_DECODE_ERROR" });
    const cfg = compat.config({ name: "compat" });
    expect(
      compat.call({ type: "call", id: "t", point: "install:test", args: { config: cfg } }),
    ).toMatchObject({
      type: "answer",
      id: "t",
      value: [
        {
          proofs: [{ query: "legacy-count", sql: "SELECT 2 AS n", params: {}, rows: [{ n: 2 }] }],
        },
      ],
    });
    expect(() =>
      defineInstallation({
        name: "dup",
        spec: ({ name }) => buildSpec(name),
        views: [modernView],
        queries: [defineQuery({ name: "modern-view", sql: "SELECT 1 AS n", row: rowSchema })],
      }),
    ).toThrow(QueryError);
  });

  it("handles install:warn with optional read-only network power and empty default", () => {
    const plain = defineInstallation({
      name: "plain",
      spec: ({ name }) => buildSpec(name),
    });
    expect(plain.call({ type: "call", id: "w0", point: "install:warn", args: {} })).toEqual({
      type: "answer",
      id: "w0",
      value: [],
    });

    let seenPowers: CheckWarnPowers | undefined;
    const noNet = defineInstallation({
      name: "nonet",
      config: (settings: { readonly name: string; readonly flag?: boolean }) => ({
        name: settings.name,
        flag: settings.flag ?? false,
      }),
      spec: ({ name }) => buildSpec(name),
      warn: (cfg, powers): readonly CheckWarning[] => {
        seenPowers = powers;
        return cfg.flag ? [{ path: "flag", message: "flag is on", fix: "turn flag off" }] : [];
      },
    });
    expect(
      noNet.call({
        type: "call",
        id: "w1",
        point: "install:warn",
        args: { config: { name: "nonet", flag: true } },
      }),
    ).toEqual({
      type: "answer",
      id: "w1",
      value: [{ path: "flag", message: "flag is on", fix: "turn flag off" }],
    });
    expect(seenPowers?.network).toBeUndefined();

    const g = globalThis as Record<string, unknown>;
    const requests: unknown[] = [];
    const withNet = defineInstallation({
      name: "withnet",
      capabilities: ["network"],
      spec: ({ name }) => buildSpec(name),
      warn: (cfg, powers) => {
        if (powers.network === undefined) {
          return [{ path: "net", message: "missing", fix: "grant" }];
        }
        if (cfg.name === "write-try") {
          powers.network({ url: "http://127.0.0.1:9/x", method: "POST" });
          return [];
        }
        if (cfg.name === "fail-try") {
          throw new PluginCallError("PROBE_DOWN", "network probe failed");
        }
        const resp = powers.network({ url: "http://127.0.0.1:9/releases" });
        return resp.body === "[]"
          ? [{ path: "releases", message: "no releases", fix: "publish one" }]
          : [];
      },
    });
    try {
      g["__telar_network"] = (raw: string) => {
        requests.push(JSON.parse(raw));
        return JSON.stringify({
          ok: true,
          status: 200,
          headers: {},
          body: "[]",
          startedAt: "2026-01-01T00:00:00Z",
          endedAt: "2026-01-01T00:00:00Z",
        });
      };
      expect(
        withNet.call({
          type: "call",
          id: "w2",
          point: "install:warn",
          args: { config: { name: "withnet" } },
        }),
      ).toEqual({
        type: "answer",
        id: "w2",
        value: [{ path: "releases", message: "no releases", fix: "publish one" }],
      });
      expect(requests).toEqual([{ url: "http://127.0.0.1:9/releases" }]);
      expect(
        withNet.call({
          type: "call",
          id: "w3",
          point: "install:warn",
          args: { config: { name: "write-try" } },
        }),
      ).toMatchObject({ type: "error", id: "w3", code: "GRANT_REFUSED" });
      expect(
        withNet.call({
          type: "call",
          id: "w4",
          point: "install:warn",
          args: { config: { name: "fail-try" } },
        }),
      ).toEqual({
        type: "error",
        id: "w4",
        code: "PROBE_DOWN",
        message: "network probe failed",
      });
    } finally {
      delete g["__telar_network"];
    }
  });
});

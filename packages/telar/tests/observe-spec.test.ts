import { describe, expect, it } from "vitest";
import {
  type Check,
  SpecCompileError,
  answer,
  anyOf,
  bound,
  check,
  checkFailed,
  compile,
  contract,
  defineClass,
  fields,
  guide,
  installation,
  protocol,
  role,
  step,
  t,
  withGuide,
} from "../src/spec.js";
import { scenario } from "../src/scenario.js";
import { admitWithTelar } from "./telar-bin.js";

const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const empty = contract("empty", {});
const repoHead = contract("repo-head", {
  repo: t.string({ nonEmpty: true }),
  head: t.string({ nonEmpty: true }),
});

describe("check observe declarations", () => {
  it("compiles observe with $check refs and leaves checks without observe unchanged", () => {
    const ciGreen = check("ci.green", {
      input: repoHead,
      observe: {
        observer: "telar.std/observe/github-checks/1",
        params: {
          repo: { $check: "repo" },
          head: { $check: "head" },
          at: "merge-commit",
          failOnMergeConflict: true,
          byRepo: { api: { owner: "acme", name: "api", required: ["build"] } },
        },
      },
    });
    const manual = check("manual.ok", { input: repoHead });
    const data = fields({
      repo: t.string({ nonEmpty: true }),
      head: t.string({ nonEmpty: true }),
    });
    const ship = protocol("ship", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data,
      steps: [
        step("go", {
          from: "open",
          to: "done",
          needs: [
            answer(lead, empty),
            ciGreen({ repo: data.repo, head: data.head }),
            manual({ repo: data.repo, head: data.head }),
          ],
        }),
      ],
    });
    const spec = compile(
      installation({
        name: "obs-demo",
        roles: [lead],
        classes: [ops],
        root: ship,
        protocols: [ship],
        roster: { seating: {}, caps: {} },
      }),
    );
    expect(spec.checks["ci.green"]?.observe).toEqual({
      observer: "telar.std/observe/github-checks/1",
      params: {
        repo: { $check: "repo" },
        head: { $check: "head" },
        at: "merge-commit",
        failOnMergeConflict: true,
        byRepo: { api: { owner: "acme", name: "api", required: ["build"] } },
      },
    });
    expect("observe" in (spec.checks["manual.ok"] ?? {})).toBe(false);

    const sc = scenario({
      id: "obs/network",
      title: "network stub builder",
      spec,
      world: {
        network: [
          {
            method: "GET",
            path: "/repos/acme/api/commits/abc1234/check-runs",
            status: 200,
            body: { check_runs: [] },
          },
        ],
      },
    })
      .open("$c", { protocol: "ship", data: { repo: "api", head: "abc1234" } })
      .build();
    expect(sc.world?.network).toHaveLength(1);
  });

  it("rejects unknown $check fields and combining evaluator with observe", () => {
    const badRef = check("ci.bad", {
      input: repoHead,
      observe: {
        observer: "telar.std/observe/github-checks/1",
        params: { repo: { $check: "missing" } },
      },
    });
    const data = fields({ repo: t.string({ nonEmpty: true }), head: t.string({ nonEmpty: true }) });
    const makeSpec = (c: Check<string, typeof repoHead>) => {
      const p = protocol("p", {
        states: ["open", "done"],
        start: "open",
        final: ["done"],
        data,
        steps: [
          step("go", {
            from: "open",
            to: "done",
            needs: [c({ repo: data.repo, head: data.head })],
          }),
        ],
      });
      return compile(
        installation({
          name: "bad",
          roles: [lead],
          classes: [ops],
          root: p,
          protocols: [p],
          roster: { seating: {}, caps: {} },
        }),
      );
    };
    expect(() => makeSpec(badRef)).toThrow(SpecCompileError);

    const both = check("ci.both", {
      input: repoHead,
      evaluator: "telar.std/compare/1",
      observe: {
        observer: "telar.std/observe/http-status/1",
        params: { url: "https://example.com/health", expectStatus: 200 },
      },
    });
    expect(() => makeSpec(both)).toThrow(/both evaluator and observe/);
  });

  it("omits expect on default check needs and emits expect: false for checkFailed", () => {
    const ciGreen = check("ci.green", { input: repoHead });
    const data = fields({
      repo: t.string({ nonEmpty: true }),
      head: t.string({ nonEmpty: true }),
    });
    const ship = protocol("ship", {
      states: ["merging", "ci-failed", "done"],
      start: "merging",
      final: ["done"],
      data,
      steps: [
        step("merge", {
          from: "merging",
          to: "done",
          needs: [answer(lead, empty), ciGreen({ repo: data.repo, head: data.head })],
        }),
        step("ci-failed", {
          from: "merging",
          to: "ci-failed",
          needs: [
            checkFailed(
              ciGreen(
                { repo: data.repo, head: data.head },
                { guide: (i) => guide`CI failed for ${i.head}` },
              ),
            ),
          ],
        }),
        step("retry", {
          from: "ci-failed",
          to: "merging",
          bound: bound("ci-retries", { max: 3, onLimit: lead }),
          needs: [
            answer(lead, empty),
            withGuide(
              checkFailed(ciGreen({ repo: data.repo, head: data.head })),
              guide`Retrying ${data.head}`,
            ),
          ],
        }),
      ],
    });
    const spec = compile(
      installation({
        name: "check-failed-demo",
        roles: [lead],
        classes: [ops],
        root: ship,
        protocols: [ship],
        roster: { seating: {}, caps: {} },
      }),
    );
    const steps = spec.protocols["ship"]?.steps;
    const mergeCheck = steps?.[0]?.needs[1];
    const failedCheck = steps?.[1]?.needs[0];
    const retryCheck = steps?.[2]?.needs[1];
    expect(mergeCheck).toBeDefined();
    expect("expect" in (mergeCheck ?? {})).toBe(false);
    expect(failedCheck).toEqual({
      kind: "check",
      check: "ci.green",
      args: { repo: { $field: "repo" }, head: { $field: "head" } },
      expect: false,
      guide: "CI failed for {{head}}",
    });
    expect(retryCheck).toEqual({
      kind: "check",
      check: "ci.green",
      args: { repo: { $field: "repo" }, head: { $field: "head" } },
      expect: false,
      guide: "Retrying {{head}}",
    });
    const { showJson } = admitWithTelar(spec);
    expect(showJson.length).toBeGreaterThan(0);
  });

  it("emits advisory: true on CheckDecl and omits advisory when false or absent", () => {
    const data = fields({
      repo: t.string({ nonEmpty: true }),
      head: t.string({ nonEmpty: true }),
    });
    const makeSpec = (advisory?: boolean) => {
      const ci = check("ci.green", { input: repoHead, advisory });
      const ship = protocol("ship", {
        states: ["open", "done"],
        start: "open",
        final: ["done"],
        data,
        steps: [
          step("go", {
            from: "open",
            to: "done",
            needs: [answer(lead, empty), ci({ repo: data.repo, head: data.head })],
          }),
        ],
      });
      return compile(
        installation({
          name: "adv-demo",
          roles: [lead],
          classes: [ops],
          root: ship,
          protocols: [ship],
          roster: { seating: {}, caps: {} },
        }),
      );
    };
    const absent = makeSpec(undefined);
    const explicitFalse = makeSpec(false);
    const explicitTrue = makeSpec(true);
    expect("advisory" in (absent.checks["ci.green"] ?? {})).toBe(false);
    expect("advisory" in (explicitFalse.checks["ci.green"] ?? {})).toBe(false);
    expect(JSON.stringify(absent)).toBe(JSON.stringify(explicitFalse));
    expect(explicitTrue.checks["ci.green"]?.advisory).toBe(true);
    const { showJson } = admitWithTelar(explicitTrue);
    expect(showJson.length).toBeGreaterThan(0);
  });

  it("refuses an advisory check inside anyOf (direct or nested)", () => {
    const data = fields({
      repo: t.string({ nonEmpty: true }),
      head: t.string({ nonEmpty: true }),
    });
    const adv = check("adv.ci", { input: repoHead, advisory: true });
    const gate = check("gate.ok", { input: repoHead });
    const build = (need: ReturnType<typeof anyOf>) => {
      const ship = protocol("ship", {
        states: ["open", "done"],
        start: "open",
        final: ["done"],
        data,
        steps: [step("go", { from: "open", to: "done", needs: [need] })],
      });
      return compile(
        installation({
          name: "adv-any-demo",
          roles: [lead],
          classes: [ops],
          root: ship,
          protocols: [ship],
          roster: { seating: {}, caps: {} },
        }),
      );
    };
    const a = adv({ repo: data.repo, head: data.head });
    const g = gate({ repo: data.repo, head: data.head });
    expect(() => build(anyOf(a, g))).toThrow(SpecCompileError);
    expect(() => build(anyOf(g, anyOf(g, a)))).toThrow(SpecCompileError);
  });
});

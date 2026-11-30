import { describe, expect, it } from "vitest";
import {
  type Check,
  SpecCompileError,
  answer,
  check,
  compile,
  contract,
  defineClass,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "../src/spec.js";
import { scenario } from "../src/scenario.js";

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
        governedBy: ops,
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
          governedBy: ops,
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
});

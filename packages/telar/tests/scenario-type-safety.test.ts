import { spawnSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  ScenarioCompileError,
  absent,
  bindCase,
  bindMessage,
  bindSeatRef,
  contains,
  scenario,
  stepById,
  stepIdOf,
  type TelarScenarioV1,
} from "../src/scenario.js";
import { spawnTelarTest, telarBinary, testScenarioWithTelar, withScratchDir } from "./telar-bin.js";
import {
  ack,
  answer,
  check,
  compile,
  contract,
  defineClass,
  fields,
  guide,
  installation,
  message,
  protocol,
  role,
  step,
  t,
} from "../src/spec.js";

const nonEmpty = t.string({ nonEmpty: true });
const owner = role("owner", { view: "all" });
const ops = defineClass("ops", { authorized: [owner] });
const workData = fields({ title: nonEmpty });
const replyShape = contract("reply-shape", { note: nonEmpty });
const pingMsg = message("ping", {
  payload: replyShape,
  template: (p) => guide`${p.note}`,
  ack: ack.none(),
});
const ciGreen = check("ci.green", { input: contract("ci-in", { title: nonEmpty }) });
const work = protocol("work", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: workData,
  steps: [
    step("finish", {
      from: "open",
      to: "done",
      needs: [answer(owner, replyShape)],
    }),
  ],
});
const demoInstall = installation({
  name: "type-check-demo",
  roles: [owner],
  classes: [ops],
  root: work,
  protocols: [work],
  checks: [ciGreen],
  messages: [pingMsg],
  roster: { seating: {}, caps: {}, grants: {} },
});

const dataAssertScenario = (title: string) =>
  scenario({ id: "demo/data-assert", title: "data assert", spec: demoInstall })
    .open("$c1", { protocol: work, data: { title: "x" } })
    .bindSeat("$s1", { binding: "case", role: owner, case: "$c1" })
    .answer(
      { case: "$c1", seat: "$s1", payload: { note: "done" } },
      { id: "finish", expect: { states: { $c1: "done" }, data: { $c1: { title } } } },
    )
    .build();

describe("telar/scenario type safety and runtime validation", () => {
  it("accepts telar/spec handles, bind helpers, match operators, withScope, and step ids", () => {
    const built = scenario({
      id: "demo/type-safe",
      title: "Typed scenario with telar/spec handles",
      stories: ["story-1"],
      spec: demoInstall,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open(
        "$w1",
        { protocol: work, data: { title: "ship" } },
        {
          id: "open-work",
          note: "open root case",
          expect: {
            states: { $w1: "open" },
            phases: { $w1: "open" },
            data: { $w1: { title: contains("shi"), missing: absent } },
          },
        },
      )
      .bindSeat("$o1", { binding: "case", role: owner, case: "$w1" })
      .message(
        {
          case: "$w1",
          seat: "$o1",
          toRole: owner,
          messageKind: pingMsg,
          payload: { note: "hello" },
        },
        {
          bind: { $m1: bindMessage(pingMsg, { case: "$w1" }) },
          expect: {
            trail: {
              scope: "step",
              contains: [{ kind: "message-recorded", case: "$w1", message: "$m1" }],
            },
          },
        },
      )
      .read({ seat: "$o1", message: "$m1" })
      .withScope("sub", { cases: { $c: "$w1" }, seats: { $s: "$o1" } }, (sub) =>
        sub.bindSeat("$tmp", { binding: "case", role: owner, case: "$c" }).answer(
          { case: "$c", seat: "$s", payload: { note: "done" } },
          {
            id: "finish",
            expect: {
              states: { $c: "done" },
              seatDebts: { $tmp: [] },
            },
          },
        ),
      )
      .build();

    expect(built.format).toBe("telar.scenario/1");
    expect(built.stories).toEqual(["story-1"]);
    const first = stepById(built, "open-work");
    expect(stepIdOf(first)).toBe("open-work");
    expect(stepById(built, "sub/finish").input).toEqual({
      kind: "answer",
      case: "$w1",
      seat: "$o1",
      payload: { note: "done" },
    });
    expect(built.steps[4]?.input).toEqual({
      kind: "bind-seat",
      binding: "case",
      role: "owner",
      case: "$w1",
      as: "sub_tmp",
    });
  });

  it("rejects invalid aliases and mismatched alias kinds at compile time", () => {
    const base = scenario({
      id: "demo/neg",
      title: "negative compile checks",
      spec: demoInstall,
    })
      .open("$c1", { protocol: work, data: { title: "x" } })
      .bindSeat("$s1", { binding: "all", role: owner });

    // Compile-time checks verified by tsrs --noEmit (never executed at runtime)
    const compileTimeNegatives = () => {
      // @ts-expect-error alias must start with $
      base.open("c2", { protocol: work, data: { title: "x" } });
      // @ts-expect-error alias cannot start with $$
      base.open("$$c2", { protocol: work, data: { title: "x" } });
      // @ts-expect-error duplicate alias $c1
      base.open("$c1", { protocol: work, data: { title: "x" } });
      // @ts-expect-error unbound case alias $missing
      base.answer({ case: "$missing", seat: "$s1", payload: {} });
      // @ts-expect-error seat alias passed as case
      base.answer({ case: "$s1", seat: "$s1", payload: {} });
      // @ts-expect-error case alias passed as seat
      base.answer({ case: "$c1", seat: "$c1", payload: {} });
      // @ts-expect-error case alias passed as message
      base.read({ seat: "$s1", message: "$c1" });
      base.answer(
        { case: "$c1", seat: "$s1", payload: {} },
        {
          // @ts-expect-error unbound case alias key in expect.states
          expect: { states: { $nope: "done" } },
        },
      );
      base.answer(
        { case: "$c1", seat: "$s1", payload: {} },
        {
          // @ts-expect-error unbound seat alias key in expect.seatDebts
          expect: { seatDebts: { $c1: [] } },
        },
      );
      base.answer(
        { case: "$c1", seat: "$s1", payload: {} },
        {
          // @ts-expect-error unbound embedded alias in expect.trail
          expect: { trail: { contains: [{ kind: "step-taken", case: "$missing" }] } },
        },
      );
      base.answer(
        { case: "$c1", seat: "$s1", payload: {} },
        {
          expect: {
            states: { $c1: "done" },
            // @ts-expect-error caseData is only valid under views.$seat
            caseData: { $c1: { title: "x" } },
          },
        },
      );
      base.answer(
        { case: "$c1", seat: "$s1", payload: {} },
        {
          expect: {
            states: { $c1: "done" },
            // @ts-expect-error unknown top-level expect key
            nope: true,
          },
        },
      );
    };
    expect(typeof compileTimeNegatives).toBe("function");
  });

  it("keeps TypeScript-only builder checks that Rust cannot see", () => {
    expect(() =>
      scenario({ id: "demo/dup-step-id", title: "dup step", spec: demoInstall })
        .open("$c1", { protocol: work, data: { title: "x" } }, { id: "same" })
        .cancel({ case: "$c1", reason: "done" }, { id: "same" })
        .build(),
    ).toThrow(ScenarioCompileError);

    expect(() =>
      scenario({ id: "demo/bad-scope-prefix", title: "bad prefix", spec: demoInstall })
        .open("$c1", { protocol: work, data: { title: "x" } })
        .bindSeat("$s1", { binding: "all", role: owner })
        .withScope("BAD PREFIX", { cases: { $c: "$c1" }, seats: { $s: "$s1" } }, (sub) => sub),
    ).toThrow(ScenarioCompileError);

    const valid = scenario({ id: "demo/step-lookup", title: "step lookup", spec: demoInstall })
      .open("$c1", { protocol: work, data: { title: "x" } }, { id: "open-it" })
      .build();
    expect(() => stepById(valid, "BAD ID")).toThrow(ScenarioCompileError);
    expect(() => stepById(valid, "missing")).toThrow(ScenarioCompileError);

    expect(bindCase(work, { index: -1 })).toEqual({ kind: "case", protocol: work, index: -1 });
    expect(bindSeatRef(owner, { scope: "core" })).toEqual({
      kind: "seat",
      role: owner,
      scope: "core",
    });
  });

  it("plays a fake runner with runnerReport and records repeated work once", () => {
    const report = {
      ref: "t-1",
      state: "idle",
      holder: { runner: "fake", model: "sonnet" },
      work: [
        {
          id: "w-1",
          startedAt: "2026-11-30T10:00:00Z",
          endedAt: "2026-11-30T10:00:05Z",
          evidence: { readings: { usd: 0.42 } },
        },
      ],
    } as const;
    const sc = scenario({ id: "demo/runner-report", title: "runner report", spec: demoInstall })
      .open("$c", { protocol: work, data: { title: "x" } })
      .bindSeat("$o", { binding: "case", role: owner, case: "$c" })
      .runnerReport(
        { seat: "$o", report },
        { expect: { trail: { contains: [{ kind: "work-recorded", work_id: "w-1" }] } } },
      )
      .runnerReport(
        { seat: "$o", report },
        { expect: { trail: { absent: [{ kind: "work-recorded" }] } } },
      )
      .build();
    expect(sc.steps[2]?.input).toEqual({ kind: "runner-report", seat: "$o", report });
    withScratchDir("telar-runner-report-", (dir) => {
      expect(testScenarioWithTelar(dir, JSON.stringify(sc))).toContain("replay ok");
    });
  });

  it("enforces expect.data on an answer: the correct title passes and an impossible one fails on data", () => {
    withScratchDir("telar-data-assert-", (dir) => {
      const ok = spawnTelarTest(dir, JSON.stringify(dataAssertScenario("x")));
      expect(ok.status).toBe(0);
      expect(ok.stdout).toContain("replay ok");
    });
    withScratchDir("telar-data-assert-bad-", (dir) => {
      const bad = spawnTelarTest(dir, JSON.stringify(dataAssertScenario("impossible")));
      expect(bad.status).not.toBe(0);
      expect(`${bad.stdout}${bad.stderr}`).toContain("steps[2] data.$c1");
    });
  });

  it("passes check evidence through worldEvent and types it apart from hint", () => {
    const evidence = { readings: { "lint-warnings": 5 }, durationMs: 1200 } as const;
    const event = { kind: "check", check: ciGreen, args: { title: "x" }, ok: true } as const;
    const sc = scenario({ id: "demo/evidence", title: "evidence", spec: demoInstall })
      .worldEvent({ ...event, evidence })
      .build();
    expect(sc.steps[0]?.input).toEqual({
      kind: "world-event",
      event: { kind: "check", check: "ci.green", args: { title: "x" }, ok: true, evidence },
    });
    scenario({ id: "demo/evidence-hint", title: "both", spec: demoInstall })
      // @ts-expect-error a check event takes a hint or evidence, not both
      .worldEvent({ ...event, hint: "h", evidence });
    scenario({ id: "demo/evidence-shape", title: "bad shape", spec: demoInstall })
      // @ts-expect-error readings are numbers
      .worldEvent({ ...event, evidence: { readings: { "lint-warnings": "five" } } });
  });

  it("types a source step's instance against an inline config's sources", () => {
    const source = { source: "telar.std/source/schedule/1", opens: { protocol: "work" } };
    const sc = scenario({
      id: "demo/source",
      title: "source",
      spec: demoInstall,
      config: { sources: { standup: source } },
    })
      .worldEvent({ kind: "source", instance: "standup" })
      .build();
    expect(sc.steps[0]?.input).toEqual({
      kind: "world-event",
      event: { kind: "source", instance: "standup" },
    });
    scenario({ id: "demo/source-unknown", title: "unknown", spec: demoInstall })
      .config({ sources: { standup: source } })
      // @ts-expect-error nightly is not under config.sources
      .worldEvent({ kind: "source", instance: "nightly" });
    scenario({ id: "demo/source-none", title: "none", spec: demoInstall, config: {} })
      // @ts-expect-error a config without sources names no instance
      .worldEvent({ kind: "source", instance: "standup" });
    scenario({ id: "demo/source-later", title: "later", spec: demoInstall }).worldEvent({
      kind: "source",
      instance: "any-name-checked-at-load",
    });
  });

  it("defers wire validation to Rust so invalid scenarios are refused once with the Rust message", () => {
    const bin = telarBinary();
    const cases: readonly {
      readonly name: string;
      readonly sc: TelarScenarioV1;
      readonly expectErr: string;
    }[] = [
      {
        name: "empty-steps",
        sc: scenario({ id: "demo/empty", title: "empty", spec: demoInstall }).build(),
        expectErr: "steps",
      },
      {
        name: "bad-id",
        sc: scenario({ id: "BAD ID", title: "bad", spec: demoInstall })
          .open("$c1", { protocol: work, data: { title: "x" } })
          .build(),
        expectErr: "id",
      },
      {
        name: "dup-story",
        sc: scenario({
          id: "demo/dup-story",
          title: "dup story",
          stories: ["story-1", "story-1"],
          spec: demoInstall,
        })
          .open("$c1", { protocol: work, data: { title: "x" } })
          .build(),
        expectErr: "stories",
      },
      {
        name: "bad-clock-at",
        sc: scenario({ id: "demo/bad-clock", title: "bad clock", spec: demoInstall })
          .clock({ at: "2026-02-30T00:00:00Z" })
          .build(),
        expectErr: "invalid UTC ISO-8601 timestamp",
      },
      {
        name: "empty-runner-ref",
        sc: scenario({ id: "demo/empty-ref", title: "empty ref", spec: demoInstall })
          .bindSeat("$o", { binding: "all", role: owner })
          .runnerReport({ seat: "$o", report: { ref: "", state: "idle" } })
          .build(),
        expectErr: "steps[1].input.report.ref",
      },
      {
        name: "neg-clock",
        sc: scenario({ id: "demo/neg-clock", title: "neg clock", spec: demoInstall })
          .clock({ advanceMs: -1 })
          .build(),
        expectErr: "advanceMs",
      },
    ];

    withScratchDir("telar-scenario-w11-", (dir) => {
      for (const item of cases) {
        const caseDir = join(dir, item.name);
        mkdirSync(caseDir);
        const res = spawnTelarTest(caseDir, JSON.stringify(item.sc));
        expect(res.status, item.name).not.toBe(0);
        const combined = `${res.stdout}\n${res.stderr}`;
        expect(combined, item.name).toContain(item.expectErr);
      }

      const badPackScenario = scenario({
        id: "demo/bad-clock-pack",
        title: "bad clock refused by telar check",
        spec: demoInstall,
      })
        .clock({ at: "2026-02-30T00:00:00Z" })
        .build();
      const compiledSpec = compile(demoInstall);
      const installSrc = [
        `const SPEC = ${JSON.stringify(compiledSpec)};`,
        `const PACK = [${JSON.stringify(badPackScenario)}];`,
        `export const demo = { config(cfg) { return cfg; } };`,
        `export const declare = { type: "declare", v: 1, name: "demo", capabilities: [], opens: [], fills: [], wraps: [] };`,
        `export function call(frame) {`,
        `  if (frame.point === "install:admit") return { type: "answer", id: frame.id, value: [] };`,
        `  if (frame.point === "install:spec") return { type: "answer", id: frame.id, value: SPEC };`,
        `  if (frame.point === "install:pack") return { type: "answer", id: frame.id, value: PACK };`,
        `  return { type: "error", id: frame.id, code: "UNKNOWN", message: frame.point };`,
        `}`,
        "",
      ].join("\n");
      writeFileSync(join(dir, "installation.mjs"), installSrc, "utf8");
      const env = {
        ...process.env,
        XDG_CONFIG_HOME: join(dir, ".xdg-config"),
        XDG_DATA_HOME: join(dir, ".xdg-data"),
        XDG_STATE_HOME: join(dir, ".xdg-state"),
      };
      const initRes = spawnSync(bin, ["init", "./installation.mjs"], {
        cwd: dir,
        env,
        encoding: "utf8",
      });
      expect(initRes.status).toBe(0);
      const checkRes = spawnSync(bin, ["check"], {
        cwd: dir,
        env,
        encoding: "utf8",
      });
      expect(checkRes.status).toBe(1);
      expect(checkRes.stdout).toMatch(/^error: [^]*\(CHECK_FAILED\)\n/);
      expect(checkRes.stdout).toContain("steps[0].input.at: invalid UTC ISO-8601 timestamp");
      expect(checkRes.stdout).not.toContain("ScenarioCompileError");
    });
  });
});

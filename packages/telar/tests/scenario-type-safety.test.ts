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
  validateScenario,
  type TelarScenarioV1,
} from "../src/scenario.js";
import {
  ack,
  answer,
  check,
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
  governedBy: ops,
  roles: [owner],
  classes: [ops],
  root: work,
  protocols: [work],
  checks: [ciGreen],
  messages: [pingMsg],
  roster: { seating: {}, caps: {}, grants: {} },
});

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
    };
    expect(typeof compileTimeNegatives).toBe("function");
  });

  it("reports runtime ScenarioCompileError on malformed scenarios", () => {
    expect(() => scenario({ id: "demo/empty", title: "empty", spec: demoInstall }).build()).toThrow(
      ScenarioCompileError,
    );

    expect(() =>
      scenario({ id: "BAD ID", title: "bad", spec: demoInstall })
        .open("$c1", { protocol: work, data: { title: "x" } })
        .build(),
    ).toThrow(ScenarioCompileError);

    expect(() =>
      scenario({
        id: "demo/dup-story",
        title: "dup story",
        stories: ["story-1", "story-1"],
        spec: demoInstall,
      })
        .open("$c1", { protocol: work, data: { title: "x" } })
        .build(),
    ).toThrow(ScenarioCompileError);

    expect(() =>
      scenario({ id: "demo/bad-clock", title: "bad clock", spec: demoInstall })
        .clock({ at: "not-a-timestamp" })
        .build(),
    ).toThrow(ScenarioCompileError);

    expect(() =>
      scenario({ id: "demo/neg-clock", title: "neg clock", spec: demoInstall })
        .clock({ advanceMs: -1 })
        .build(),
    ).toThrow(ScenarioCompileError);

    expect(() =>
      scenario({ id: "demo/dup-step-id", title: "dup step", spec: demoInstall })
        .open("$c1", { protocol: work, data: { title: "x" } }, { id: "same" })
        .cancel({ case: "$c1", reason: "done" }, { id: "same" })
        .build(),
    ).toThrow(ScenarioCompileError);

    const cyclicRaw: TelarScenarioV1 = {
      format: "telar.scenario/1",
      id: "demo/cyclic",
      title: "cyclic bind",
      spec: "./demo.spec.json",
      steps: [
        {
          input: { kind: "clock", advanceMs: 1 },
          bind: {
            a: { kind: "case", protocol: "work", parent: "$b" },
            b: { kind: "case", protocol: "work", parent: "$a" },
          },
        },
      ],
    };
    expect(() => {
      validateScenario(cyclicRaw);
    }).toThrow(ScenarioCompileError);

    expect(bindCase(work, { index: -1 })).toEqual({ kind: "case", protocol: work, index: -1 });
    expect(bindSeatRef(owner, { scope: "core" })).toEqual({
      kind: "seat",
      role: owner,
      scope: "core",
    });
  });
});

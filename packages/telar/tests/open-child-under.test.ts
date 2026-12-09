import { describe, expect, it } from "vitest";
import {
  SpecCompileError,
  answer,
  compile,
  contract,
  defineClass,
  fields,
  installation,
  openChild,
  protocol,
  protocolRef,
  role,
  step,
  t,
} from "../src/spec.js";

const nonEmpty = t.string({ nonEmpty: true });
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const ansShape = contract("ans", { note: nonEmpty });

describe("openChild under", () => {
  it("emits under on wire form and leaves declaring protocol children empty", () => {
    const convRef = protocolRef("conv");
    const followup = protocol("followup", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({ title: nonEmpty }),
      steps: [step("finish", { from: "open", to: "done", needs: [answer(lead, ansShape)] })],
    });
    const esc = protocol("esc", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({ title: nonEmpty }),
      steps: [
        step("spawn-followup", {
          from: "open",
          to: "done",
          needs: [answer(lead, ansShape)],
          then: [
            openChild(followup, {
              under: convRef,
              for: lead,
              data: { title: "from-esc" },
            }),
          ],
        }),
      ],
    });
    const conv = protocol("conv", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({ title: nonEmpty }),
      children: [followup],
      steps: [
        step("escalate", {
          from: "open",
          to: "done",
          needs: [answer(lead, ansShape)],
          then: [openChild(esc, { for: lead, data: { title: "e" } })],
        }),
      ],
    });
    const compiled = compile(
      installation({
        name: "under-demo",
        roles: [lead],
        classes: [ops],
        root: conv,
        protocols: [conv, esc, followup],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );

    expect(compiled.protocols["esc"]?.children).toEqual([]);
    expect(compiled.protocols["esc"]?.steps[0]?.then).toEqual([
      {
        kind: "open-child",
        protocol: "followup",
        under: "conv",
        forRole: "lead",
        dataMap: { title: { $literal: "from-esc" } },
      },
    ]);
    expect(compiled.protocols["conv"]?.children).toEqual(["followup", "esc"]);
    expect(compiled.protocols["conv"]?.steps[0]?.then).toEqual([
      {
        kind: "open-child",
        protocol: "esc",
        forRole: "lead",
        dataMap: { title: { $literal: "e" } },
      },
    ]);
    expect("under" in (compiled.protocols["conv"]?.steps[0]?.then[0] ?? {})).toBe(false);
  });

  it("rejects an invalid under protocol identifier during compile", () => {
    const badRef = protocolRef("Bad_Name");
    const followup = protocol("followup", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({ title: nonEmpty }),
      steps: [step("finish", { from: "open", to: "done", needs: [answer(lead, ansShape)] })],
    });
    const conv = protocol("conv", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({ title: nonEmpty }),
      children: [followup],
      steps: [
        step("spawn", {
          from: "open",
          to: "done",
          needs: [answer(lead, ansShape)],
          then: [openChild(followup, { under: badRef, for: lead, data: { title: "x" } })],
        }),
      ],
    });
    expect(() =>
      compile(
        installation({
          name: "bad-under",
          roles: [lead],
          classes: [ops],
          root: conv,
          protocols: [conv, followup],
          roster: { seating: {}, caps: {}, grants: {} },
        }),
      ),
    ).toThrow(SpecCompileError);
  });
});

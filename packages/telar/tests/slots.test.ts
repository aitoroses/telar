import { describe, expect, it } from "vitest";
import {
  SpecCompileError,
  answer,
  compile,
  contract,
  defineInstallation,
  fields,
  guide,
  installation,
  protocol,
  role,
  slot,
  step,
  t,
} from "../src/spec.js";

const worker = role("worker", { view: "all" });
const workData = fields({ title: t.string({ nonEmpty: true }) });
const doneAns = contract("done-ans", {});

function buildInstallation(opts?: {
  readonly protocolSlots?: Readonly<
    Record<string, readonly ["queued" | "building" | "done", ...("queued" | "building" | "done")[]]>
  >;
  readonly needSlot?: string;
  readonly rosterSlots?: Readonly<Record<string, number | { limit: number; reserved: number }>>;
}) {
  const work = protocol("work", {
    states: ["queued", "building", "done"],
    start: "queued",
    final: ["done"],
    slots: opts?.protocolSlots ?? { build: ["building"] },
    data: workData,
    steps: [
      step("enter", {
        from: "queued",
        to: "building",
        needs: [slot(opts?.needSlot ?? "build", { guide: guide`wait for build slot` })],
      }),
      step("finish", {
        from: "building",
        to: "done",
        needs: [answer(worker, doneAns)],
      }),
    ],
  });
  return installation({
    name: "slot-demo",
    roles: [worker],
    classes: [],
    root: work,
    protocols: [work],
    roster: {
      seating: {},
      bindings: { worker: { by: "all" } },
      caps: {},
      ...(opts?.rosterSlots !== undefined ? { slots: opts.rosterSlots } : {}),
    },
  });
}

describe("named slots", () => {
  it("compiles protocol.slots, slot() needs, and roster.slots to wire format", () => {
    const wire = compile(buildInstallation({ rosterSlots: { build: 2 } }));
    expect(wire.protocols["work"]?.slots).toEqual({ build: ["building"] });
    expect(wire.protocols["work"]?.steps[0]?.needs).toEqual([
      { kind: "slot", slot: "build", guide: "wait for build slot" },
    ]);
    expect(wire.roster.slots).toEqual({ build: 2 });
  });

  it("keeps reservations inside the adopted capacity", () => {
    const build = { limit: 3, reserved: 1 };
    expect(compile(buildInstallation({ rosterSlots: { build } })).roster.slots).toEqual({ build });
    for (const reserved of [-1, 0.5, 4]) {
      expect(() =>
        compile(buildInstallation({ rosterSlots: { build: { limit: 3, reserved } } })),
      ).toThrow(SpecCompileError);
    }
  });

  it("omits roster.slots when unset", () => {
    const wire = compile(buildInstallation());
    expect(wire.roster.slots).toBeUndefined();
  });

  it("rejects invalid slot declarations, needs, and capacities", () => {
    expect(() => compile(buildInstallation({ needSlot: "missing" }))).toThrow(SpecCompileError);
    expect(() => compile(buildInstallation({ protocolSlots: { build: ["done"] } }))).toThrow(
      SpecCompileError,
    );
    expect(() =>
      compile(buildInstallation({ protocolSlots: { build: ["building", "building"] } })),
    ).toThrow(SpecCompileError);
    expect(() => compile(buildInstallation({ rosterSlots: { ghost: 1 } }))).toThrow(
      SpecCompileError,
    );
    expect(() => compile(buildInstallation({ rosterSlots: { build: 0 } }))).toThrow(
      SpecCompileError,
    );
    expect(() => compile(buildInstallation({ rosterSlots: { build: 1.5 } }))).toThrow(
      SpecCompileError,
    );
  });

  it("merges host config.slots into roster.slots in defineInstallation", () => {
    const inst = defineInstallation({
      name: "slot-demo",
      spec: () => buildInstallation(),
    });
    const configured = inst.config({ name: "slot-demo", slots: { build: 3 } });
    expect(configured.spec.roster.slots).toEqual({ build: 3 });

    const reply = inst.call({
      type: "call",
      id: "1",
      point: "install:spec",
      args: { config: { name: "slot-demo", slots: { build: 4 } } },
    });
    expect(reply.type).toBe("answer");
    if (reply.type === "answer") {
      expect(reply.value).toMatchObject({ roster: { slots: { build: 4 } } });
    }
  });
});

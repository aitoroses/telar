import { describe, expect, it } from "vitest";
import {
  compile,
  defineInstallation,
  defineUpcaster,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "../src/spec.js";

const input = {
  case: "c-000001",
  protocol: "work",
  state: "open",
  from: "a",
  to: "b",
  data: { title: "x" },
  facts: [{ id: "f-000001", batch: "b-000001", kind: "case-opened", payload: {} }],
};

const addOwner = defineUpcaster({
  id: "acme/upcaster/work/1",
  upcast: ({ data, facts }) => ({ data: { ...data, owner: facts[0]?.kind ?? "none" } }),
});

function demo(upcast: typeof addOwner.upcast) {
  return defineInstallation({
    name: "acme",
    spec: () => {
      throw new Error("unused");
    },
    upcasters: [defineUpcaster({ id: addOwner.id, upcast })],
  });
}

describe("defineInstallation upcasters", () => {
  it("declares each upcaster as a fill point and answers its upcast", () => {
    const acme = demo(addOwner.upcast);
    expect(acme.declare.fills).toEqual([
      "surface:inbox",
      "surface:attach",
      "upcaster:acme/upcaster/work/1",
    ]);
    const reply = acme.call({
      type: "call",
      id: "1",
      point: `upcaster:${addOwner.id}`,
      args: input,
    });
    expect(reply).toEqual({
      type: "answer",
      id: "1",
      value: { data: { title: "x", owner: "case-opened" } },
    });
  });

  it("answers an error when the upcast is not {data: object}", () => {
    const extra = { data: {}, note: "x" };
    const loose = demo(() => extra);
    const reply = loose.call({
      type: "call",
      id: "1",
      point: `upcaster:${addOwner.id}`,
      args: input,
    });
    expect(reply).toMatchObject({ type: "error", code: "INVALID_UPCAST" });
  });

  it("refuses an upcaster outside the installation's namespace", () => {
    expect(() =>
      defineInstallation({
        name: "other",
        spec: () => {
          throw new Error("unused");
        },
        upcasters: [addOwner],
      }),
    ).toThrow(/must belong to installation "other"/);
  });

  it("refuses an id that is not <installation>/upcaster/<name>/<v>", () => {
    expect(() => defineUpcaster({ id: "acme/upcaster/Work/1", upcast: (i) => i })).toThrow(
      /must match <installation>\/upcaster\/<name>\/<v>/,
    );
  });
});

describe("protocol upcaster", () => {
  it("compiles to the protocol's upcaster id", () => {
    const worker = role("worker", { view: "all" });
    const work = protocol("work", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({ title: t.string({ nonEmpty: true }) }),
      upcaster: addOwner.id,
      steps: [step("finish", { from: "open", to: "done" })],
    });
    const spec = compile(
      installation({
        name: "acme",
        roles: [worker],
        classes: [],
        root: work,
        protocols: [work],
        roster: { seating: {}, caps: {}, grants: {} },
      }),
    );
    expect(spec.protocols["work"]?.upcaster).toBe("acme/upcaster/work/1");
  });
});

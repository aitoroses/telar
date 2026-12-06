import { describe, expect, it } from "vitest";
import {
  contract,
  defineClass,
  defineInstallation,
  defineRunner,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
  answer,
} from "../src/spec.js";

const worker = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [worker] });
const empty = contract("empty", {});
const work = protocol("work", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [step("finish", { from: "open", to: "done", needs: [answer(worker, empty)] })],
});

const seen: unknown[] = [];
const fake = defineRunner({
  id: "acme/runner/fake/1",
  options: { "~standard": { version: 1, vendor: "t", validate: (v: unknown) => ({ value: v ?? {} }) } },
  wake(input) {
    seen.push((input as unknown as Record<string, unknown>)["continuing"]);
    return { ref: input.ref ?? "r-1", state: "idle" };
  },
  poll: ({ ref }) => ({ ref, state: "idle" }),
  end: () => {},
});

const acme = defineInstallation({
  name: "acme",
  capabilities: ["process"],
  runners: [fake],
  spec: ({ name }) =>
    installation({
      name,
      roles: [worker],
      classes: [ops],
      root: work,
      protocols: [work],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
});

const wake = (id: string, extra: Record<string, unknown>) =>
  acme.call({
    type: "call",
    id,
    point: "runner:wake",
    args: {
      runner: "acme/runner/fake/1",
      seat: { installation: "acme", seat: "s-000001", role: "worker", binding: { kind: "all" } },
      prompt: "go",
      options: {},
      ...extra,
    },
  });

describe("c-000300 runner:wake continuing", () => {
  it("refuses a wake without a boolean continuing", () => {
    seen.length = 0;
    for (const extra of [{}, { continuing: "true" }, { continuing: 1 }, { continuing: null }]) {
      expect(wake("w", extra)).toMatchObject({
        type: "error",
        id: "w",
        code: "INVALID_INPUT",
        message: "runner:wake requires a boolean continuing",
      });
    }
    expect(seen).toEqual([]);
  });

  it("passes continuing through to the runner's wake", () => {
    seen.length = 0;
    expect(wake("a", { continuing: true, ref: "r-9" })).toMatchObject({ type: "answer", id: "a" });
    expect(wake("b", { continuing: false })).toMatchObject({ type: "answer", id: "b" });
    expect(seen).toEqual([true, false]);
  });
});

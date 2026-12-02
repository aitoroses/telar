import { describe, expect, it } from "vitest";
import { scenario } from "../src/scenario.js";
import {
  answer,
  bound,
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
import { ISO_UTC_VALIDATOR_ID, isoUtcTimestamp } from "../src/std.js";
import { runScenarioWithTelar } from "./telar-bin.js";

describe("telar.std/iso-utc/1 validator", () => {
  it("exports ISO_UTC_VALIDATOR_ID and compiles isoUtcTimestamp schema", () => {
    expect(ISO_UTC_VALIDATOR_ID).toBe("telar.std/iso-utc/1");

    const ts = isoUtcTimestamp();
    expect(ts.node).toEqual({
      tag: "primitive",
      wire: {
        kind: "string",
        nonEmpty: true,
        brand: "IsoUtcTimestamp",
        validator: "telar.std/iso-utc/1",
        audience: "agent",
        description: "UTC ISO-8601 timestamp ending in Z (for example 2026-12-02T14:00:00Z)",
        examples: ["2026-12-02T14:00:00Z"],
      },
    });

    const custom = isoUtcTimestamp({
      description: "Earliest UTC instant to accept",
      examples: ["2024-02-29T23:59:59Z"],
      audience: "person",
    });
    expect(custom.node).toEqual({
      tag: "primitive",
      wire: {
        kind: "string",
        nonEmpty: true,
        brand: "IsoUtcTimestamp",
        validator: "telar.std/iso-utc/1",
        audience: "person",
        description: "Earliest UTC instant to accept",
        examples: ["2024-02-29T23:59:59Z"],
      },
    });
  });

  it("refuses invalid timestamps without changing state or charging bounds, then accepts valid UTC", () => {
    const lead = role("lead", { view: "all" });
    const ops = defineClass("ops", { authorized: [lead] });
    const shape = contract("schedule-answer", {
      after: isoUtcTimestamp({ description: "UTC timestamp floor" }),
    });
    const work = protocol("work", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: fields({ label: t.string({ nonEmpty: true }) }),
      steps: [
        step("schedule", {
          from: "open",
          to: "done",
          bound: bound({ max: 1, onLimit: lead }),
          needs: [answer(lead, shape)],
        }),
      ],
    });
    const inst = installation({
      name: "iso-utc-demo",
      roles: [lead],
      classes: [ops],
      root: work,
      protocols: [work],
      roster: { seating: {}, caps: {}, grants: {} },
    });

    const compiled = compile(inst);
    expect(compiled.schemas["schedule-answer"]).toMatchObject({
      kind: "struct",
      fields: {
        after: {
          schema: {
            kind: "string",
            nonEmpty: true,
            brand: "IsoUtcTimestamp",
            validator: ISO_UTC_VALIDATOR_ID,
          },
        },
      },
    });

    const invalidCases = [
      "now",
      "2026-12-02 14:00:00Z",
      "2026-12-02T14:00:00",
      "2026-12-02T14:00:00+02:00",
      "2026-02-30T00:00:00Z",
      "2025-02-29T00:00:00Z",
      "2026-13-01T00:00:00Z",
      "2026-12-02T24:00:00Z",
    ];

    let builder = scenario({
      id: "std/iso-utc-validation",
      title: "telar.std/iso-utc/1 rejects invalid timestamps and preserves state and bound",
      spec: inst,
      world: { clockStart: "2026-12-02T14:00:00Z" },
    })
      .open("$c1", { protocol: work, data: { label: "alpha" } })
      .bindSeat("$lead", { binding: "case", role: lead, case: "$c1" });

    builder = builder.answer(
      { case: "$c1", seat: "$lead", payload: { after: "" } },
      {
        expect: {
          result: {
            ok: false,
            code: "INVALID_ANSWER_SHAPE",
            fields: [
              { path: "/after", code: "too-short" },
              { path: "/after", code: "validator:telar.std/iso-utc/1" },
            ],
          },
          states: { $c1: "open" },
        },
      },
    );

    for (const bad of invalidCases) {
      builder = builder.answer(
        { case: "$c1", seat: "$lead", payload: { after: bad } },
        {
          expect: {
            result: {
              ok: false,
              code: "INVALID_ANSWER_SHAPE",
              fields: [{ path: "/after", code: "validator:telar.std/iso-utc/1" }],
            },
            states: { $c1: "open" },
          },
        },
      );
    }

    const sc = builder
      .answer(
        { case: "$c1", seat: "$lead", payload: { after: "2024-02-29T23:59:59Z" } },
        {
          expect: {
            result: { ok: true },
            states: { $c1: "done" },
          },
        },
      )
      .build();

    const out = runScenarioWithTelar(sc);
    expect(out).toContain("PASSED test 0 (std/iso-utc-validation");
  });
});

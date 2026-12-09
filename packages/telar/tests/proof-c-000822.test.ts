import { describe, expect, it } from "vitest";
import { checkAction } from "../src/contract.js";
import { contract, defineAction, defineQuery, fakeFiles, fakeRead, t, type StandardSchema, type WorldPowers } from "../src/spec.js";

const row: StandardSchema<unknown> = {
  "~standard": { version: 1, vendor: "proof", validate: (value) => ({ value }) },
};
const ids = defineQuery({ name: "ids", sql: "SELECT id FROM cases", row });
const granted: WorldPowers = {
  roots: {},
  files: fakeFiles(),
  read: fakeRead({ rows: { ids: [{ id: "c-000001" }] } }),
  network: () => {
    throw new Error("unexpected network call");
  },
  process: () => {
    throw new Error("unexpected process call");
  },
};
const cases = [{ input: {}, powers: granted }];
const out = contract("peek-out", { seen: t.string() });
const input = contract("peek-in", {});

const propagating = defineAction({
  id: "proof/action/propagating/1",
  input,
  output: out,
  run: (_i, powers) => ({ seen: JSON.stringify(powers.read.query(ids, {})) }),
});

const swallowing = defineAction({
  id: "proof/action/swallowing/1",
  input,
  output: out,
  run: (_i, powers) => {
    try {
      return { seen: JSON.stringify(powers.read.query(ids, {})) };
    } catch {
      return { seen: "none" };
    }
  },
});

const blind = defineAction({
  id: "proof/action/blind/1",
  input,
  output: out,
  run: () => ({ seen: "none" }),
});

describe("checkAction on an action that reads the trail", () => {
  it("accepts an action that lets the refused read propagate", () => {
    expect(checkAction(propagating, { cases })).toEqual([]);
  });

  it("accepts an action that never reads", () => {
    expect(checkAction(blind, { cases })).toEqual([]);
  });

  it("refuses an action that swallows the refused read and ends in success", () => {
    const violations = checkAction(swallowing, { cases });
    expect(violations.map((v) => v.rule)).toEqual(["grant"]);
    expect(violations[0]?.message).toContain("GRANT_REFUSED");
  });
});

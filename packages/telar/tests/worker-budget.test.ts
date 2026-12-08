import { describe, expect, it } from "vitest";
import { parseWorkerBudget } from "../vitest.config.js";

describe("parseWorkerBudget", () => {
  it("returns undefined when no budget variable is set", () => {
    expect(parseWorkerBudget({})).toBeUndefined();
  });

  it("prefers TELAR_WORKERS over TELAR_EXPLORE_WORKERS", () => {
    expect(parseWorkerBudget({ TELAR_WORKERS: "2", TELAR_EXPLORE_WORKERS: "6" })).toBe(2);
  });

  it("falls back to TELAR_EXPLORE_WORKERS when TELAR_WORKERS is unset or invalid", () => {
    expect(parseWorkerBudget({ TELAR_EXPLORE_WORKERS: "4" })).toBe(4);
    expect(parseWorkerBudget({ TELAR_WORKERS: "0", TELAR_EXPLORE_WORKERS: "3" })).toBe(3);
    expect(parseWorkerBudget({ TELAR_WORKERS: "abc", TELAR_EXPLORE_WORKERS: "5" })).toBe(5);
  });

  it("ignores non-positive and non-numeric values", () => {
    expect(parseWorkerBudget({ TELAR_WORKERS: "0" })).toBeUndefined();
    expect(parseWorkerBudget({ TELAR_WORKERS: "-2" })).toBeUndefined();
    expect(parseWorkerBudget({ TELAR_WORKERS: "num-cpus" })).toBeUndefined();
    expect(parseWorkerBudget({ TELAR_EXPLORE_WORKERS: "" })).toBeUndefined();
  });
});

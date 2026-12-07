import { describe, expect, it } from "vitest";
import { evidenceProblems, workEvidenceProblems } from "../src/evidence.js";

describe("work evidence readingsScope", () => {
  it("accepts turn beside readings", () => {
    expect(workEvidenceProblems({ readings: { usd: 1 }, readingsScope: "turn" })).toEqual([]);
  });
  it("refuses any other value", () => {
    expect(workEvidenceProblems({ readings: { usd: 1 }, readingsScope: "session" }).length).toBeGreaterThan(0);
  });
  it("refuses a scope with no readings", () => {
    expect(workEvidenceProblems({ readingsScope: "turn" }).length).toBeGreaterThan(0);
  });
  it("keeps evidence without a scope valid", () => {
    expect(workEvidenceProblems({ readings: { usd: 1 } })).toEqual([]);
  });
  it("keeps observer and action evidence refusing the key", () => {
    expect(evidenceProblems({ readings: { usd: 1 }, readingsScope: "turn" }).length).toBeGreaterThan(0);
  });
});

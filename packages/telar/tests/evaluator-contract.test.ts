import { describe, expect, it } from "vitest";
import { checkEvaluator } from "../src/contract.js";
import { defineEvaluator, defineInstallation, type Evaluator } from "../src/spec.js";

const majority = defineEvaluator({
  id: "acme/evaluator/majority/1",
  evaluate: ({ votes }) => {
    const list = Array.isArray(votes) ? votes : [];
    const yes = list.filter((v) => v === true).length;
    return yes * 2 > list.length
      ? { holds: true, evidence: `${String(yes)} of ${String(list.length)}` }
      : { holds: false };
  },
});

const fixture = {
  cases: [
    { args: { votes: [true, true, false] }, holds: true },
    { args: { votes: [true, false] }, holds: false },
  ],
};

describe("evaluator contract", () => {
  it("passes for a pure evaluator that decides both ways", () => {
    expect(checkEvaluator(majority, fixture)).toEqual([]);
  });

  it("refuses an evaluator whose result changes between two calls", () => {
    let calls = 0;
    const flaky: Evaluator = {
      id: "acme/evaluator/flaky/1",
      evaluate: ({ votes }) => {
        calls += 1;
        return { holds: Array.isArray(votes) && votes.length === 3, evidence: String(calls) };
      },
    };
    expect(checkEvaluator(flaky, fixture).map((v) => v.rule)).toEqual(["pure", "pure"]);
  });

  it("refuses a result that is not {holds, evidence?}", () => {
    const loose: Evaluator = {
      id: "acme/evaluator/loose/1",
      evaluate: () => ({ holds: true, evidence: "" }),
    };
    expect(checkEvaluator(loose, fixture).map((v) => v.rule)).toContain("shape");
  });

  it("refuses an evaluator that never fails", () => {
    const always: Evaluator = { id: "acme/evaluator/always/1", evaluate: () => ({ holds: true }) };
    expect(checkEvaluator(always, fixture).map((v) => v.rule)).toEqual(["decides", "decides"]);
  });
});

describe("defineInstallation evaluators", () => {
  it("refuses a raw check fill and names the evaluator fill point", () => {
    expect(() =>
      defineInstallation({
        name: "acme",
        spec: () => {
          throw new Error("unused");
        },
        fills: { "check:acme.majority": () => ({ holds: true }) },
      }),
    ).toThrow(/declare the evaluator with defineEvaluator/);
  });

  it("refuses an evaluator outside the installation's namespace", () => {
    expect(() =>
      defineInstallation({
        name: "other",
        spec: () => {
          throw new Error("unused");
        },
        evaluators: [majority],
      }),
    ).toThrow(/must belong to installation "other"/);
  });
});

import { describe, expect, it } from "vitest";
import {
  SpecCompileError,
  answer,
  authorize,
  compile,
  contract,
  defineClass,
  installation,
  protocol,
  role,
  step,
  t,
} from "../src/spec.js";

const owner = role("owner", { view: "all" });
const proxy = role("proxy", { view: "all" });
const outsider = role("outsider", { view: "all" });

const caseData = contract("case-data", {});
const ansShape = contract("ans", {
  decisions: t.array(
    contract("decision", {
      decision: t.string({ nonEmpty: true }),
      evidence: t.array(
        contract("ev-ref", {
          kind: t.string({ nonEmpty: true }),
          id: t.string({ nonEmpty: true }),
        }),
      ),
    }),
  ),
});

function buildSpec(moneyClass: ReturnType<typeof defineClass<"money">>) {
  const work = protocol("work", {
    states: ["open", "done"],
    start: "open",
    final: ["done"],
    data: caseData,
    steps: [
      step("spend", {
        from: "open",
        to: "done",
        needs: [answer([owner, proxy], ansShape), authorize(moneyClass)],
      }),
    ],
  });
  return compile(
    installation({
      name: "evidence-delegation",
      roles: [owner, proxy],
      classes: [moneyClass],
      root: work,
      protocols: [work],
      roster: {
        seating: {},
        bindings: { owner: { by: "all" }, proxy: { by: "all" } },
        caps: {},
        grants: {},
      },
    }),
  );
}

describe("defineClass delegatedWithEvidence", () => {
  it("lowers delegatedWithEvidence onto ClassDecl", () => {
    const money = defineClass("money", {
      authorized: [owner],
      delegatedWithEvidence: [
        {
          role: proxy,
          for: owner,
          field: "decisions/*/evidence",
          kinds: ["user-message"],
        },
      ],
    });
    const spec = buildSpec(money);
    expect(spec.classes["money"]?.delegatedWithEvidence).toEqual([
      {
        role: "proxy",
        forRole: "owner",
        field: "decisions/*/evidence",
        kinds: ["user-message"],
      },
    ]);
  });

  it("omits delegatedWithEvidence when unset", () => {
    const money = defineClass("money", { authorized: [owner] });
    const spec = buildSpec(money);
    expect(spec.classes["money"]).not.toHaveProperty("delegatedWithEvidence");
  });

  it("rejects unknown role, self delegation, bad field path, and duplicate kinds", () => {
    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            { role: outsider, for: owner, field: "evidence", kinds: ["user-message"] },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);

    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            { role: owner, for: owner, field: "evidence", kinds: ["user-message"] },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);

    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            { role: owner, for: proxy, field: "evidence", kinds: ["user-message"] },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);

    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            { role: proxy, for: owner, field: "evidence", kinds: ["user-message"] },
            { role: proxy, for: owner, field: "decisions/*/evidence", kinds: ["user-message"] },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);

    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            { role: proxy, for: owner, field: "decisions..evidence", kinds: ["user-message"] },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);

    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            { role: proxy, for: owner, field: "decisions/ /evidence", kinds: ["user-message"] },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);

    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            { role: proxy, for: owner, field: "decisions/ evidence", kinds: ["user-message"] },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);

    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [{ role: proxy, for: owner, field: "evidence", kinds: ["   "] }],
        }),
      ),
    ).toThrow(SpecCompileError);

    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            {
              role: proxy,
              for: owner,
              field: "evidence",
              kinds: ["user-message", "user-message"],
            },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);
  });

  it("matches core blankness rule for U+0085 in paths and kinds", () => {
    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            {
              role: proxy,
              for: owner,
              field: "decisions/\u0085/evidence",
              kinds: ["user-message"],
            },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);

    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            {
              role: proxy,
              for: owner,
              field: "decisions/\u0085evidence",
              kinds: ["user-message"],
            },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);

    expect(() =>
      buildSpec(
        defineClass("money", {
          authorized: [owner],
          delegatedWithEvidence: [
            { role: proxy, for: owner, field: "evidence", kinds: ["\u0085"] },
          ],
        }),
      ),
    ).toThrow(SpecCompileError);
  });
});

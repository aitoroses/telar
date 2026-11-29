import { describe, expect, it } from "vitest";
import {
  action,
  answer,
  authorize,
  check,
  childrenEnded,
  compile,
  contract,
  defineClass,
  fields,
  guide,
  installation,
  protocol,
  role,
  step,
  t,
} from "../src/spec.js";
import { admitWithTelar } from "./telar-bin.js";

const nonEmpty = t.string({ nonEmpty: true });

export function gatedTrainSpec() {
  const user = role("user", { view: "all" });
  const usersYes = defineClass("users-yes", {
    authorized: [user],
    admitsImpossible: true,
  });

  const versionInput = contract("version-input", { version: nonEmpty });
  const emptyOutput = contract("empty-output", {});
  const releaseDecision = contract(
    "release-decision",
    t.union({
      Publish: {},
      Hold: {},
    }),
  );
  const stopTrain = contract("stop-train", t.union({ Stop: {} }));

  const ciGreen = check("train.ci-green", { input: versionInput });
  const publish = action("train.publish", {
    input: versionInput,
    output: emptyOutput,
    class: usersYes,
    reversible: false,
  });

  const releaseData = fields({ version: nonEmpty });
  const release = protocol("release", {
    states: ["boarded", "green", "published", "held"],
    start: "boarded",
    final: ["published", "held"],
    data: releaseData,
    steps: [
      step("ci-passes", {
        from: "boarded",
        to: "green",
        needs: [ciGreen({ version: releaseData.version })],
      }),
      step("publish", {
        from: "green",
        to: "published",
        needs: [answer(user, releaseDecision, ["Publish"]), authorize(usersYes)],
        then: [publish({ version: releaseData.version })],
        guide: guide`Publish ${releaseData.version}?`,
      }),
      step("hold", {
        from: "green",
        to: "held",
        needs: [answer(user, releaseDecision, ["Hold"])],
      }),
    ],
  });

  const trainData = fields({ name: nonEmpty });
  const train = protocol("train", {
    states: ["running", "stopped"],
    start: "running",
    final: ["stopped"],
    data: trainData,
    children: [release],
    steps: [
      step("stop", {
        from: "running",
        to: "stopped",
        needs: [answer(user, stopTrain, ["Stop"]), childrenEnded({ allowEmpty: true })],
        optional: true,
      }),
    ],
  });

  return compile(
    installation({
      name: "gated-train",
      governedBy: usersYes,
      roles: [user],
      classes: [usersYes],
      root: train,
      protocols: [train, release],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  );
}

describe("telar-proto catalog/04-gated-train port", () => {
  it("compiles to valid telar.spec/1 and is admitted by the telar binary", () => {
    const spec = gatedTrainSpec();
    expect(spec.format).toBe("telar.spec/1");
    expect(spec.name).toBe("gated-train");
    expect(spec.governedBy).toBe("users-yes");
    expect(spec.classes["users-yes"]).toEqual({
      authorizedRoles: ["user"],
      requires: [],
      admitsImpossible: true,
    });
    expect(spec.checks["train.ci-green"]).toEqual({ input: "version-input" });
    expect(spec.actions["train.publish"]).toEqual({
      input: "version-input",
      output: "empty-output",
      class: "users-yes",
      reversible: false,
    });
    expect(spec.protocols["release"]?.steps.map((s) => s.name)).toEqual([
      "ci-passes",
      "publish",
      "hold",
    ]);
    expect(spec.protocols["train"]?.children).toEqual(["release"]);

    const admitted = admitWithTelar(spec);
    expect(JSON.parse(admitted.showJson)).toMatchObject({ format: "telar.show/1" });
  });
});

// Catalog 04. Deterministic, with a human gate (ADR 0005).
// Demands: the core with no runtime at all; a class that waits, and silence is not a yes.
// Roles: the user, and nobody else. No role has a runtime.
// Work: a release train. Each release boards, waits for its CI check, and is published only on the user's yes.
// World: a CI check (`train.ci-green`) reported by the world, and a publish action that cannot be undone.
// Trail: the engine's trail. A release's final state is the record of what was published.
// Human interface: the user's debt on the green release, paid with `telar answer`.
// Measures: no spend, because no turn runs. Time from boarding to the user's yes.
import { scenario } from "telar/scenario";
import {
  answer,
  authorize,
  check,
  childrenEnded,
  contract,
  defineAction,
  defineClass,
  defineInstallation,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const user = role("user", { view: "all" });
const usersYes = defineClass("users-yes", { authorized: [user], admitsImpossible: true });

export const versionInput = contract("version-input", { version: nonEmpty });
const releaseDecision = contract("release-decision", t.union({ Publish: {}, Hold: {} }));
const stopTrain = contract("stop-train", t.union({ Stop: {} }));

const ciGreen = check("train.ci-green", { input: versionInput });
const publish = defineAction({
  id: "releases/action/publish/1",
  input: versionInput,
  output: contract("empty-output", {}),
  class: usersYes,
  reversible: false,
  run: () => ({}),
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
    }),
    step("hold", { from: "green", to: "held", needs: [answer(user, releaseDecision, ["Hold"])] }),
  ],
});

const train = protocol("train", {
  states: ["running", "stopped"],
  start: "running",
  final: ["stopped"],
  data: fields({ name: nonEmpty }),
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

export const releases = defineInstallation({
  name: "releases",
  actions: [publish],
  spec: ({ name }) =>
    installation({
      name,
      governedBy: usersYes,
      roles: [user],
      classes: [usersYes],
      root: train,
      protocols: [train, release],
      roster: { seating: {}, bindings: { user: { by: "all" } }, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => [
    scenario({
      id: "releases/silence-is-not-a-yes",
      title:
        "a green release waits however long the user is silent, and only their yes publishes it, once",
      stories: ["catalog-04"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z", actions: { "releases/action/publish/1": { returns: {} } } },
    })
      .open("$train", { protocol: train, data: { name: "main" } })
      .open("$green", { protocol: release, parent: "$train", data: { version: "1.2.0" } })
      .open("$red", { protocol: release, parent: "$train", data: { version: "1.3.0" } })
      .bindSeat("$user", { binding: "all", role: user })
      .worldEvent(
        { kind: "check", check: ciGreen, args: { version: "1.2.0" }, ok: true },
        { expect: { states: { $green: "green", $red: "boarded" } } },
      )
      .worldEvent(
        { kind: "check", check: ciGreen, args: { version: "1.3.0" }, ok: false },
        { expect: { states: { $red: "boarded" } } },
      )
      .clock({ advanceMs: 30 * 24 * 60 * 60 * 1000 }, { expect: { states: { $green: "green", $red: "boarded" } } })
      .answer(
        { case: "$green", seat: "$user", payload: { _tag: "Publish" } },
        {
          expect: {
            states: { $green: "published" },
            phases: { $green: "closed" },
            trail: {
              scope: "all",
              counts: [
                { match: { kind: "action-completed", action: "releases/action/publish/1" }, equals: 1 },
              ],
            },
          },
        },
      )
      .build(),
    scenario({
      id: "releases/no-holds",
      title: "the user's no holds a green release",
      stories: ["catalog-04"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$train", { protocol: train, data: { name: "main" } })
      .open("$r", { protocol: release, parent: "$train", data: { version: "2.0.0" } })
      .bindSeat("$user", { binding: "all", role: user })
      .worldEvent({ kind: "check", check: ciGreen, args: { version: "2.0.0" }, ok: true })
      .answer(
        { case: "$r", seat: "$user", payload: { _tag: "Hold" } },
        { expect: { states: { $r: "held" }, phases: { $r: "closed" } } },
      )
      .build(),
  ],
});

export const { declare, call } = releases;

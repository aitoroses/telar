// Gap: a scenario cannot run an action, so the publish that cannot be undone is never proven.
// expect: action execution, class, revert, and release are outside T5a
import { scenario } from "telar/scenario";
import {
  action,
  answer,
  authorize,
  contract,
  defineClass,
  defineInstallation,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const user = role("user", { view: "all" });
const usersYes = defineClass("users-yes", { authorized: [user], admitsImpossible: true });
const versionInput = contract("version-input", { version: t.string({ nonEmpty: true }) });
const publish = action("train.publish", {
  input: versionInput,
  output: contract("empty-output", {}),
  class: usersYes,
  reversible: false,
});
const releaseData = fields({ version: t.string({ nonEmpty: true }) });
const release = protocol("release", {
  states: ["green", "published"],
  start: "green",
  final: ["published"],
  data: releaseData,
  steps: [
    step("publish", {
      from: "green",
      to: "published",
      needs: [answer(user, contract("yes", t.union({ Publish: {} }))), authorize(usersYes)],
      then: [publish({ version: releaseData.version })],
    }),
  ],
});

export const publishing = defineInstallation({
  name: "publishing",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: usersYes,
      roles: [user],
      classes: [usersYes],
      root: release,
      protocols: [release],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => [
    scenario({
      id: "publishing/yes-publishes-once",
      title: "the user's yes publishes the release once",
      stories: ["catalog-04"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$r", { protocol: release, data: { version: "1.2.0" } })
      .bindSeat("$user", { binding: "all", role: user })
      .answer(
        { case: "$r", seat: "$user", payload: { _tag: "Publish" } },
        { expect: { states: { $r: "published" }, phases: { $r: "closed" } } },
      )
      .build(),
  ],
});

export const { declare, call } = publishing;

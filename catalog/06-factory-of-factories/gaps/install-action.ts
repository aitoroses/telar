// Gap: the world installs a founded spec: a scenario cannot run an action, so the install that starts the founded installation is never proven.
// expect: action execution, class, revert, and release are outside T5a
import { scenario } from "telar/scenario";
import {
  action,
  check,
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

const nonEmpty = t.string({ nonEmpty: true });
const user = role("user", { view: "all" });
const usersYes = defineClass("users-yes", { authorized: [user], admitsImpossible: true });
const specInput = contract("spec-input", { spec: nonEmpty });
const specSound = check("telar.spec-sound", { input: specInput });
const install = action("telar.install", {
  input: specInput,
  output: contract("installed", { installation: nonEmpty }),
  class: usersYes,
  reversible: false,
});
const foundingData = fields({ spec: nonEmpty });
const founding = protocol("founding", {
  states: ["drafted", "installed"],
  start: "drafted",
  final: ["installed"],
  data: foundingData,
  steps: [
    step("install", {
      from: "drafted",
      to: "installed",
      needs: [specSound({ spec: foundingData.spec })],
      then: [install({ spec: foundingData.spec })],
    }),
  ],
});

export const installing = defineInstallation({
  name: "installing",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: usersYes,
      roles: [user],
      classes: [usersYes],
      root: founding,
      protocols: [founding],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => [
    scenario({
      id: "installing/sound-spec-installs",
      title: "a sound spec is installed once",
      stories: ["catalog-06"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$f", { protocol: founding, data: { spec: '{"format":"telar.spec/1"}' } })
      .worldEvent(
        { kind: "check", check: specSound, args: { spec: '{"format":"telar.spec/1"}' }, ok: true },
        { expect: { states: { $f: "installed" }, phases: { $f: "closed" } } },
      )
      .build(),
  ],
});

export const { declare, call } = installing;

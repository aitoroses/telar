// Gap: telar admits a spec carried in a case's data: telar admits telar.spec/1 only at its own boundary (telar check, telar adopt), and no evaluator computes that admission inside a run, so the world must be trusted to say a founded spec is sound.
// expect: did not declare evaluator:admitting/evaluator/spec-sound/1
import { scenario } from "telar/scenario";
import {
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
const specSound = check("telar.spec-sound", {
  input: contract("spec-input", { spec: nonEmpty }),
  evaluator: "admitting/evaluator/spec-sound/1",
});
const foundingData = fields({ spec: nonEmpty });
const founding = protocol("founding", {
  states: ["drafted", "admitted"],
  start: "drafted",
  final: ["admitted"],
  data: foundingData,
  steps: [
    step("admit", {
      from: "drafted",
      to: "admitted",
      needs: [specSound({ spec: foundingData.spec })],
    }),
  ],
});

export const admitting = defineInstallation({
  name: "admitting",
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
      id: "admitting/malformed-spec-is-refused",
      title: "telar refuses a malformed spec in a case's data, with its reasons",
      stories: ["catalog-06"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open(
        "$f",
        { protocol: founding, data: { spec: '{"name":"half"}' } },
        {
          expect: { states: { $f: "drafted" }, phases: { $f: "open" } },
        },
      )
      .build(),
  ],
});

export const { declare, call } = admitting;

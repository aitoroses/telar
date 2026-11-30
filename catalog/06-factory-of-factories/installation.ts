// Catalog 06. A factory of factories (ADR 0005).
// Demands: the spec as data; an installation as another's world.
// Roles: the user, who orders a founding; a founder, who writes the spec of an installation.
// Work: a founding. The founder sends a spec as telar.spec/1 JSON, the world says whether it is sound, installs it and sees it run.
// World: telar itself. `telar.spec-sound` admits the spec, `factories/action/install/1` records the installation the spec names, once and for good (no power lets one installation install another), `telar.ran` says the founded installation has run a case.
// Trail: the factory's trail holds the founded spec as case data; the founded installation keeps a trail of its own.
// Human interface: the user opens a founding and closes the factory; the founded installation has humans of its own.
// Measures: spend per founding, and the founded installation's own measures.
// Gaps: specSoundEvaluator, a test that must fail (telar has no evaluator that admits a spec carried in a case's data).
import { scenario } from "telar/scenario";
import {
  ActionError,
  type InstallationTest,
  answer,
  authorize,
  check,
  childrenEnded,
  compile,
  contract,
  defineAction,
  defineClass,
  defineInstallation,
  engine,
  fields,
  fromAnswer,
  installation,
  protocol,
  role,
  set,
  step,
  t,
  type TelarSpecV1,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });

// The installation a founder writes: a release gated on its user's yes, the smallest of catalog 04.
const releaseSpec = (): TelarSpecV1 => {
  const owner = role("user", { view: "all" });
  const ownersYes = defineClass("users-yes", { authorized: [owner], admitsImpossible: true });
  const release = protocol("release", {
    states: ["green", "published"],
    start: "green",
    final: ["published"],
    data: fields({ version: nonEmpty }),
    steps: [
      step("publish", {
        from: "green",
        to: "published",
        needs: [answer(owner, contract("publish", t.union({ Publish: {} }))), authorize(ownersYes)],
      }),
    ],
  });
  return compile(
    installation({
      name: "releases",
      governedBy: ownersYes,
      roles: [owner],
      classes: [ownersYes],
      root: release,
      protocols: [release],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  );
};

// What a seat sends is JSON: the spec arrives as text, never as code.
const founded = JSON.stringify(releaseSpec());

const user = role("user", { view: "all" });
const founder = role("founder", { view: "all" });
const usersYes = defineClass("users-yes", { authorized: [user], admitsImpossible: true });

const specDraft = contract("spec-draft", { installation: nonEmpty, spec: nonEmpty });
const closeFactory = contract("close-factory", t.union({ Close: {} }));

const specSound = check("telar.spec-sound", { input: contract("spec-input", { spec: nonEmpty }) });
const install = defineAction({
  id: "factories/action/install/1",
  input: contract("install-input", { spec: nonEmpty }),
  output: contract("installed", { installation: nonEmpty }),
  class: usersYes,
  reversible: false,
  run: ({ spec }) => {
    const name: unknown = Reflect.get(JSON.parse(spec), "name");
    if (typeof name !== "string" || name.length === 0) {
      throw new ActionError("INVALID_SPEC", "the founded spec names no installation");
    }
    return { installation: name };
  },
});
const ran = check("telar.ran", { input: contract("ran-input", { installation: nonEmpty }) });

const foundingData = fields({
  what: nonEmpty,
  installation: engine(t.optional(nonEmpty)),
  spec: engine(t.optional(nonEmpty)),
});
const founding = protocol("founding", {
  states: ["asked", "drafted", "installed", "running"],
  start: "asked",
  final: ["running"],
  data: foundingData,
  steps: [
    step("draft", {
      from: "asked",
      to: "drafted",
      needs: [answer(founder, specDraft)],
      then: [
        set(foundingData.installation, fromAnswer("installation")),
        set(foundingData.spec, fromAnswer("spec")),
      ],
    }),
    step("install", {
      from: "drafted",
      to: "installed",
      needs: [specSound({ spec: foundingData.spec })],
      then: [install({ spec: foundingData.spec })],
    }),
    step("see-it-run", {
      from: "installed",
      to: "running",
      needs: [ran({ installation: foundingData.installation })],
    }),
  ],
});

const factory = protocol("factory", {
  states: ["open", "closed"],
  start: "open",
  final: ["closed"],
  data: fields({ name: nonEmpty }),
  children: [founding],
  steps: [
    step("close", {
      from: "open",
      to: "closed",
      needs: [answer(user, closeFactory, ["Close"]), childrenEnded({ allowEmpty: true })],
      optional: true,
    }),
  ],
});

/**
 * Gap: telar admits a spec carried in a case's data. telar admits telar.spec/1 only at its own
 * boundary (telar check, telar adopt), and no evaluator computes that admission inside a run, so the
 * world must be trusted to say a founded spec is sound. When telar closes the gap, this test fails as
 * "passed": move it into the factory.
 */
function specSoundEvaluator(): InstallationTest {
  const soundCheck = check("telar.spec-sound", {
    input: contract("spec-input", { spec: nonEmpty }),
    evaluator: "admitting/evaluator/spec-sound/1",
  });
  const draftData = fields({ spec: nonEmpty });
  const drafting = protocol("founding", {
    states: ["drafted", "admitted"],
    start: "drafted",
    final: ["admitted"],
    data: draftData,
    steps: [
      step("admit", {
        from: "drafted",
        to: "admitted",
        needs: [soundCheck({ spec: draftData.spec })],
      }),
    ],
  });
  const spec = installation({
    name: "admitting",
    governedBy: usersYes,
    roles: [user],
    classes: [usersYes],
    root: drafting,
    protocols: [drafting],
    roster: { seating: {}, caps: {}, grants: {} },
  });
  return {
    scenario: scenario({
      id: "admitting/malformed-spec-is-refused",
      title: "telar refuses a malformed spec in a case's data, with its reasons",
      stories: ["catalog-06"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open(
        "$f",
        { protocol: drafting, data: { spec: '{"name":"half"}' } },
        { expect: { states: { $f: "drafted" }, phases: { $f: "open" } } },
      )
      .build(),
    failsWith:
      "[check.computed]: computed check telar.spec-sound: evaluator admitting/evaluator/spec-sound/1 is not registered",
  };
}

export const factories = defineInstallation({
  name: "factories",
  actions: [install],
  // The factory's own spec reaches telar as telar.spec/1 data, the same form a founder sends.
  spec: ({ name }) =>
    JSON.parse(
      JSON.stringify(
        compile(
          installation({
            name,
            governedBy: usersYes,
            roles: [user, founder],
            classes: [usersYes],
            root: factory,
            protocols: [factory, founding],
            roster: { seating: {}, bindings: { user: { by: "all" } }, caps: {}, grants: {} },
          }),
        ),
      ),
    ) as TelarSpecV1,
  test: () => [specSoundEvaluator()],
  pack: (_cfg, spec) => [
    scenario({
      id: "factories/founded-spec-runs",
      title:
        "a founder's spec, sent as data, is checked, installed once and runs as an installation of its own",
      stories: ["catalog-06"],
      spec,
      world: {
        clockStart: "2026-01-01T00:00:00Z",
        actions: { "factories/action/install/1": { returns: { installation: "releases" } } },
      },
    })
      .open("$factory", { protocol: factory, data: { name: "main" } })
      .open("$f", {
        protocol: founding,
        parent: "$factory",
        data: { what: "A release train gated on the user's yes." },
      })
      .bindSeat("$user", { binding: "all", role: user })
      .bindSeat("$founder", { binding: "case", role: founder, case: "$f" })
      .answer(
        { case: "$f", seat: "$founder", payload: { installation: "releases", spec: founded } },
        {
          expect: {
            states: { $f: "drafted" },
            data: { $f: { installation: "releases", spec: founded } },
          },
        },
      )
      .worldEvent(
        { kind: "check", check: specSound, args: { spec: founded }, ok: true },
        {
          expect: {
            states: { $f: "installed" },
            phases: { $f: "open" },
            trail: {
              scope: "step",
              counts: [
                {
                  match: { kind: "action-completed", action: "factories/action/install/1", ok: true },
                  equals: 1,
                },
              ],
            },
          },
        },
      )
      .worldEvent(
        { kind: "check", check: ran, args: { installation: "releases" }, ok: true },
        { expect: { states: { $f: "running" }, phases: { $f: "closed" } } },
      )
      .answer(
        { case: "$factory", seat: "$user", payload: { _tag: "Close" } },
        {
          expect: {
            states: { $factory: "closed" },
            trail: {
              scope: "all",
              contains: [
                { kind: "check-observed", case: "$f", check: "telar.spec-sound", ok: true },
                { kind: "child-ended", parent: "$factory", child: "$f" },
              ],
            },
          },
        },
      )
      .build(),
    scenario({
      id: "factories/unsound-spec-never-installs",
      title:
        "a spec the world finds unsound is never installed, and the founder cannot skip the check",
      stories: ["catalog-06"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$factory", { protocol: factory, data: { name: "main" } })
      .open("$f", {
        protocol: founding,
        parent: "$factory",
        data: { what: "Half an installation." },
      })
      .bindSeat("$founder", { binding: "case", role: founder, case: "$f" })
      .answer(
        { case: "$f", seat: "$founder", payload: { installation: "half" } },
        {
          expect: {
            result: { ok: false, code: "INVALID_ANSWER_SHAPE" },
            states: { $f: "asked" },
          },
        },
      )
      .answer(
        {
          case: "$f",
          seat: "$founder",
          payload: { installation: "half", spec: '{"name":"half"}' },
        },
        { expect: { states: { $f: "drafted" } } },
      )
      .worldEvent(
        { kind: "check", check: specSound, args: { spec: '{"name":"half"}' }, ok: false },
        {
          expect: {
            states: { $f: "drafted" },
            phases: { $f: "open" },
            trail: { scope: "all", absent: [{ kind: "action-requested" }] },
          },
        },
      )
      .worldEvent(
        { kind: "check", check: ran, args: { installation: "half" }, ok: true },
        { expect: { states: { $f: "drafted" }, phases: { $f: "open" } } },
      )
      .build(),
  ],
});

export const { declare, call } = factories;

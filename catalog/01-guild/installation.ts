// Catalog 01. guild, everything together (ADR 0005).
// Demands: bounds, blind readings and classes in one installation, the way guild uses them.
// Roles: the user, a builder bound to the change, and reviewers each bound to one reading (blind). No role
// has a runtime here; guild's seats are agents, which a scenario plays.
// Work: a change. The builder submits it, two blind readings judge it, and the user merges it or sends it
// back. The builder may submit twice; after that only the user can drop it.
// World: nothing beyond the engine. guild's worktrees, drafts and CI are its hosts', not the core's.
// Trail: the engine's trail. Each round's readings are child cases with their verdicts; the bound's limit
// is a fact in it.
// Human interface: the user's debt on a read change (merge or rework) and on a change whose rounds are
// spent (drop), paid with `telar answer`.
// Measures: rounds per change, readings per round, and how many of them passed.
// Gaps: none. guild's full suite lives in its own repo; this is the smallest spec that needs all three.
import { absent, bindCase, scenario } from "telar/scenario";
import {
  answer,
  authorize,
  bound,
  boundReached,
  childrenEnded,
  childrenEndedIn,
  contract,
  defineClass,
  defineInstallation,
  fields,
  installation,
  openChild,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const user = role("user", { view: "all" });
const builder = role("builder", { view: "lineage" });
const reviewer = role("reviewer", { view: "blind" });
const merging = defineClass("merging", { authorized: [user] });

const work = contract("work", t.union({ Submit: {} }));
const verdict = contract("verdict", t.union({ Pass: {}, Fail: {} }));
const decision = contract("decision", t.union({ Merge: {}, Rework: {}, Drop: {} }));

const readingData = fields({ change: nonEmpty, lens: nonEmpty });
/** One reviewer's blind judgment of one round: it sees this case and its change, never the other reading. */
const reading = protocol("reading", {
  states: ["reading", "passed", "failed"],
  start: "reading",
  final: ["passed", "failed"],
  data: readingData,
  steps: [
    step("pass", { from: "reading", to: "passed", needs: [answer(reviewer, verdict, ["Pass"])] }),
    step("fail", { from: "reading", to: "failed", needs: [answer(reviewer, verdict, ["Fail"])] }),
  ],
});

const changeData = fields({ title: nonEmpty });
const change = protocol("change", {
  states: ["building", "read", "merged", "dropped"],
  start: "building",
  final: ["merged", "dropped"],
  data: changeData,
  children: [reading],
  steps: [
    step("submit", {
      from: "building",
      to: "read",
      needs: [answer(builder, work, ["Submit"])],
      then: [
        openChild(reading, {
          for: reviewer,
          data: { change: changeData.title, lens: "correctness" },
        }),
        openChild(reading, { for: reviewer, data: { change: changeData.title, lens: "design" } }),
      ],
      bound: bound("rounds", { max: 2, onLimit: user }),
    }),
    step("merge", {
      from: "read",
      to: "merged",
      needs: [
        childrenEndedIn(reading, "passed", { allowEmpty: false }),
        answer([user, builder], decision, ["Merge"]),
        authorize(merging),
      ],
    }),
    step("rework", {
      from: "read",
      to: "building",
      needs: [
        childrenEnded({ protocol: reading, allowEmpty: false }),
        answer(user, decision, ["Rework"]),
      ],
    }),
    step("drop", {
      from: "building",
      to: "dropped",
      needs: [boundReached("submit"), answer(user, decision, ["Drop"])],
    }),
  ],
});

export const guild = defineInstallation({
  name: "guild",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: merging,
      roles: [user, builder, reviewer],
      classes: [merging],
      root: change,
      protocols: [change, reading],
      roster: { seating: {}, bindings: { user: { by: "all" } }, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => {
    const submitted = (id: string, title: string) =>
      scenario({
        id,
        title,
        stories: ["catalog-01"],
        spec,
        world: { clockStart: "2026-01-01T00:00:00Z" },
      })
        .open("$c", { protocol: change, data: { title: "retry the fetch" } })
        .bindSeat("$user", { binding: "all", role: user })
        .bindSeat("$builder", { binding: "case", role: builder, case: "$c" })
        .answer(
          { case: "$c", seat: "$builder", payload: { _tag: "Submit" } },
          {
            bind: {
              $r1: bindCase(reading, { parent: "$c", index: 0 }),
              $r2: bindCase(reading, { parent: "$c", index: 1 }),
            },
            expect: {
              states: { $c: "read", $r1: "reading", $r2: "reading" },
              data: { $r1: { lens: "correctness" }, $r2: { lens: "design" } },
            },
          },
        )
        .bindSeat("$rev1", { binding: "case", role: reviewer, case: "$r1" })
        .bindSeat(
          "$rev2",
          { binding: "case", role: reviewer, case: "$r2" },
          {
            expect: {
              views: {
                $rev1: { visibleCases: ["$r1", "$c"], hiddenCases: ["$r2"] },
                $rev2: { visibleCases: ["$r2", "$c"], hiddenCases: ["$r1"] },
              },
              seatDebts: {
                $rev1: [{ case: "$r1", shape: verdict }],
                $rev2: [{ case: "$r2", shape: verdict }],
              },
            },
          },
        );
    return [
      submitted(
        "guild/blind-readings-then-the-users-merge",
        "each reviewer sees and answers only its own reading, and only the user's class merges",
      )
        .answer(
          { case: "$r2", seat: "$rev1", payload: { _tag: "Pass" } },
          {
            expect: {
              result: { ok: false, code: "SEAT_NOT_ELIGIBLE" },
              states: { $r2: "reading" },
            },
          },
        )
        .answer(
          { case: "$r1", seat: "$user", payload: { _tag: "Pass" } },
          { expect: { result: { ok: false, code: "WRONG_ROLE" }, states: { $r1: "reading" } } },
        )
        .answer({ case: "$r1", seat: "$rev1", payload: { _tag: "Pass" } })
        .answer(
          { case: "$r2", seat: "$rev2", payload: { _tag: "Pass" } },
          {
            expect: {
              states: { $c: "read", $r1: "passed", $r2: "passed" },
              phases: { $r2: "closed" },
            },
          },
        )
        .answer(
          { case: "$c", seat: "$builder", payload: { _tag: "Merge" } },
          { expect: { result: { ok: false, code: "UNAUTHORIZED_CLASS" }, states: { $c: "read" } } },
        )
        .answer(
          { case: "$c", seat: "$user", payload: { _tag: "Merge" } },
          { expect: { states: { $c: "merged" }, phases: { $c: "closed" } } },
        )
        .build(),
      submitted(
        "guild/rounds-are-bounded",
        "a failed reading sends the change back once; the third submit hits the bound and only the user can drop",
      )
        .answer({ case: "$r1", seat: "$rev1", payload: { _tag: "Fail" } })
        .answer(
          { case: "$r2", seat: "$rev2", payload: { _tag: "Pass" } },
          {
            expect: {
              states: { $r1: "failed", $r2: "passed" },
              debts: { $c: { user: { shape: decision } } },
            },
          },
        )
        .answer(
          { case: "$c", seat: "$user", payload: { _tag: "Merge" } },
          { expect: { result: { ok: false, code: "UNSATISFIED_NEED" }, states: { $c: "read" } } },
        )
        .answer(
          { case: "$c", seat: "$user", payload: { _tag: "Rework" } },
          { expect: { states: { $c: "building" } } },
        )
        .answer(
          { case: "$c", seat: "$builder", payload: { _tag: "Submit" } },
          {
            bind: {
              $r3: bindCase(reading, { parent: "$c", index: 0 }),
              $r4: bindCase(reading, { parent: "$c", index: 1 }),
            },
            expect: { states: { $c: "read", $r1: "failed", $r3: "reading", $r4: "reading" } },
          },
        )
        .bindSeat("$rev3", { binding: "case", role: reviewer, case: "$r3" })
        .bindSeat("$rev4", { binding: "case", role: reviewer, case: "$r4" })
        .answer({ case: "$r3", seat: "$rev3", payload: { _tag: "Fail" } })
        .answer({ case: "$r4", seat: "$rev4", payload: { _tag: "Pass" } })
        .answer(
          { case: "$c", seat: "$user", payload: { _tag: "Rework" } },
          { expect: { states: { $c: "building" } } },
        )
        .answer(
          { case: "$c", seat: "$builder", payload: { _tag: "Submit" } },
          {
            expect: {
              result: { ok: false, code: "BOUND_REACHED" },
              states: { $c: "building" },
              debts: { $c: { user: { shape: decision, variants: ["Drop"] } } },
              seatDebts: { $builder: [], $user: [{ case: "$c", shape: decision }] },
              trail: {
                contains: [{ kind: "bound-limit-reached", case_id: "$c" }],
                absent: [{ kind: "case-opened", protocol: "reading" }],
              },
            },
          },
        )
        .answer(
          { case: "$c", seat: "$user", payload: { _tag: "Drop" } },
          {
            expect: {
              states: { $c: "dropped" },
              phases: { $c: "closed" },
              trail: {
                scope: "all",
                counts: [{ match: { kind: "case-opened", protocol: "reading" }, equals: 4 }],
              },
            },
          },
        )
        .build(),
    ];
  },
});

export const { declare, call } = guild;

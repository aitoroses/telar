// Catalog 07. Self-improvement, hot (ADR 0005, 0008).
// Demands: the installation changes while its cases are open; a new version is tried on these cases and compared on measures with the current one before it governs.
// Roles: the user, whose yes is the class that governs the spec; the maintainer, who proposes and tries a version; a worker.
// Work: tasks, and an improvement: propose, try, compare, then adopt or drop.
// World: telar trying a version (it replays the closed tasks on the candidate and reports both spends to the maintainer) and `telar.better`, which compares them.
// Trail: one trail across versions, and every fact carries its time, so time per task is read from the trail.
// Human interface: the user's debt on a tried improvement, paid with `telar answer`; `telar adopt` then adopts the locked version.
// Measures: spend per task and per version, from the try; time per task, from the facts' `atMs`.
// Gaps: gaps/adopt-in-scenario.ts (a scenario cannot adopt a version, so a case ending on the version it opened on is never proven in a pack).
import { scenario } from "telar/scenario";
import {
  answer,
  authorize,
  check,
  childrenEnded,
  contract,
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
} from "telar/spec";

const nonEmpty = t.string({ nonEmpty: true });
const usd = t.number({ min: 0 });
const user = role("user", { view: "all" });
const maintainer = role("maintainer", { view: "all" });
const worker = role("worker", { view: "all" });
const usersYes = defineClass("users-yes", { authorized: [user], admitsImpossible: true });

const draft = contract("draft", { text: nonEmpty });
const confirm = contract("confirm", t.union({ Confirm: {} }));
const task = protocol("task", {
  states: ["asked", "drafted", "done"],
  start: "asked",
  final: ["done"],
  data: fields({ what: nonEmpty }),
  steps: [
    step("draft", { from: "asked", to: "drafted", needs: [answer(worker, draft)] }),
    step("confirm", { from: "drafted", to: "done", needs: [answer(worker, confirm)] }),
  ],
});

const trial = contract("trial", { current: usd, candidate: usd });
const decision = contract("adoption", t.union({ Adopt: {}, Drop: {} }));
const better = check("telar.better", {
  input: contract("spends", { current: usd, candidate: usd }),
});

const improvementData = fields({
  version: nonEmpty,
  current: engine(t.optional(usd)),
  candidate: engine(t.optional(usd)),
});
const improvement = protocol("improvement", {
  states: ["proposed", "tried", "better", "adopted", "dropped"],
  start: "proposed",
  final: ["adopted", "dropped"],
  data: improvementData,
  steps: [
    step("try", {
      from: "proposed",
      to: "tried",
      needs: [answer(maintainer, trial)],
      then: [
        set(improvementData.current, fromAnswer("current")),
        set(improvementData.candidate, fromAnswer("candidate")),
      ],
    }),
    step("compare", {
      from: "tried",
      to: "better",
      needs: [better({ current: improvementData.current, candidate: improvementData.candidate })],
    }),
    step("adopt", {
      from: "better",
      to: "adopted",
      needs: [answer(user, decision, ["Adopt"]), authorize(usersYes)],
    }),
    step("drop", { from: "tried", to: "dropped", needs: [answer(user, decision, ["Drop"])] }),
    step("drop-better", {
      from: "better",
      to: "dropped",
      needs: [answer(user, decision, ["Drop"])],
    }),
  ],
});

const closeWork = contract("close-work", t.union({ Close: {} }));
const work = protocol("work", {
  states: ["open", "closed"],
  start: "open",
  final: ["closed"],
  data: fields({ name: nonEmpty }),
  children: [task, improvement],
  steps: [
    step("close", {
      from: "open",
      to: "closed",
      needs: [answer(user, closeWork, ["Close"]), childrenEnded({ allowEmpty: true })],
      optional: true,
    }),
  ],
});

const start = 1_767_225_600_000; // 2026-01-01T00:00:00Z, the clock start
const hour = 60 * 60 * 1000;

export const improving = defineInstallation({
  name: "improving",
  spec: ({ name }) =>
    installation({
      name,
      governedBy: usersYes,
      roles: [user, maintainer, worker],
      classes: [usersYes],
      root: work,
      protocols: [work, task, improvement],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  pack: (_cfg, spec) => [
    scenario({
      id: "improving/tried-compared-adopted-on-yes",
      title:
        "a version is tried while a task is open, compared on spend, and adopted only on the governing class's yes",
      stories: ["catalog-07"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$work", { protocol: work, data: { name: "main" } })
      .open("$task", { protocol: task, parent: "$work", data: { what: "Sum the invoices." } })
      .bindSeat("$user", { binding: "all", role: user })
      .bindSeat("$maintainer", { binding: "all", role: maintainer })
      .bindSeat("$worker", { binding: "all", role: worker })
      .answer(
        { case: "$task", seat: "$worker", payload: { text: "1,204 EUR" } },
        { expect: { states: { $task: "drafted" } } },
      )
      .open("$v2", { protocol: improvement, parent: "$work", data: { version: "2" } })
      .answer(
        { case: "$v2", seat: "$maintainer", payload: { current: 0.2, candidate: 0.1 } },
        {
          expect: {
            states: { $v2: "tried", $task: "drafted" },
            data: { $v2: { version: "2", current: 0.2, candidate: 0.1 } },
          },
        },
      )
      .answer(
        { case: "$v2", seat: "$maintainer", payload: { _tag: "Adopt" } },
        { expect: { result: { ok: false }, states: { $v2: "tried" } } },
      )
      .worldEvent(
        { kind: "check", check: better, args: { current: 0.2, candidate: 0.1 }, ok: true },
        { expect: { states: { $v2: "better" }, phases: { $v2: "open" } } },
      )
      .clock({ advanceMs: 7 * 24 * hour }, { expect: { states: { $v2: "better" } } })
      .answer(
        { case: "$v2", seat: "$user", payload: { _tag: "Adopt" } },
        {
          expect: {
            states: { $v2: "adopted", $task: "drafted" },
            phases: { $v2: "closed", $task: "open" },
            trail: {
              scope: "step",
              contains: [{ kind: "authorization-recorded", case: "$v2" }],
            },
          },
        },
      )
      .answer(
        { case: "$task", seat: "$worker", payload: { _tag: "Confirm" } },
        { expect: { states: { $task: "done" }, phases: { $task: "closed" } } },
      )
      .build(),
    scenario({
      id: "improving/worse-version-is-dropped",
      title: "a version that spends more is never better, and the user's no drops it",
      stories: ["catalog-07"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$work", { protocol: work, data: { name: "main" } })
      .open("$v3", { protocol: improvement, parent: "$work", data: { version: "3" } })
      .bindSeat("$user", { binding: "all", role: user })
      .bindSeat("$maintainer", { binding: "all", role: maintainer })
      .answer({ case: "$v3", seat: "$maintainer", payload: { current: 0.2, candidate: 0.5 } })
      .worldEvent(
        { kind: "check", check: better, args: { current: 0.2, candidate: 0.5 }, ok: false },
        { expect: { states: { $v3: "tried" } } },
      )
      .answer(
        { case: "$v3", seat: "$user", payload: { _tag: "Adopt" } },
        { expect: { result: { ok: false }, states: { $v3: "tried" } } },
      )
      .answer(
        { case: "$v3", seat: "$user", payload: { _tag: "Drop" } },
        { expect: { states: { $v3: "dropped" }, phases: { $v3: "closed" } } },
      )
      .build(),
    scenario({
      id: "improving/time-per-task-from-the-trail",
      title: "every fact carries its time, so a task's time is read from the trail",
      stories: ["catalog-07"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$work", { protocol: work, data: { name: "main" } })
      .open("$task", { protocol: task, parent: "$work", data: { what: "Sum the refunds." } })
      .bindSeat("$worker", { binding: "all", role: worker })
      .clock({ at: "2026-01-01T02:00:00Z" })
      .answer(
        { case: "$task", seat: "$worker", payload: { text: "88 EUR" } },
        {
          expect: {
            trail: {
              scope: "step",
              contains: [
                { kind: "step-taken", case: "$task", to: "drafted", atMs: start + 2 * hour },
              ],
            },
          },
        },
      )
      .clock({ advanceMs: 3 * hour })
      .answer(
        { case: "$task", seat: "$worker", payload: { _tag: "Confirm" } },
        {
          expect: {
            states: { $task: "done" },
            trail: {
              scope: "all",
              sequence: [
                { kind: "case-opened", case: "$task", atMs: start },
                { kind: "step-taken", case: "$task", to: "drafted", atMs: start + 2 * hour },
                { kind: "step-taken", case: "$task", to: "done", atMs: start + 5 * hour },
              ],
            },
          },
        },
      )
      .build(),
  ],
});

export const { declare, call } = improving;

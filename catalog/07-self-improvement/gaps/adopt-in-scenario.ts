// Gap: adopting a version while cases are open: `telar adopt` adopts through the governing class on a live trail, but a scenario cannot adopt, so a task ending on the version it opened on while a new one opens on the adopted version is never proven in a pack.
// expect: input.adopt
import { scenario } from "telar/scenario";
import {
  answer,
  compile,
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
const worker = role("worker", { view: "all" });
const usersYes = defineClass("users-yes", { authorized: [user], admitsImpossible: true });
const draft = contract("draft", { text: nonEmpty });
const confirm = contract("confirm", t.union({ Confirm: {} }));
const taskData = fields({ what: nonEmpty });

// v1 takes two turns: the worker drafts, then confirms.
const taskV1 = protocol("task", {
  states: ["asked", "drafted", "done"],
  start: "asked",
  final: ["done"],
  data: taskData,
  steps: [
    step("draft", { from: "asked", to: "drafted", needs: [answer(worker, draft)] }),
    step("confirm", { from: "drafted", to: "done", needs: [answer(worker, confirm)] }),
  ],
});
// v2, the maintainer's proposal, takes one turn.
const taskV2 = protocol("task", {
  states: ["asked", "done"],
  start: "asked",
  final: ["done"],
  data: taskData,
  steps: [step("draft", { from: "asked", to: "done", needs: [answer(worker, draft)] })],
});

const version = (name: string, task: typeof taskV1 | typeof taskV2) =>
  installation({
    name,
    governedBy: usersYes,
    roles: [user, worker],
    classes: [usersYes],
    root: task,
    protocols: [task],
    roster: { seating: {}, caps: {}, grants: {} },
  });

export const versions = defineInstallation({
  name: "versions",
  spec: ({ name }) => version(name, taskV1),
  pack: (cfg, spec) => [
    scenario({
      id: "versions/open-case-ends-on-its-version",
      title: "after the user adopts v2, a task opened on v1 ends on v1 and a new one runs on v2",
      stories: ["catalog-07"],
      spec,
      world: { clockStart: "2026-01-01T00:00:00Z" },
    })
      .open("$old", { protocol: taskV1, data: { what: "Sum the invoices." } })
      .bindSeat("$user", { binding: "all", role: user })
      .bindSeat("$worker", { binding: "all", role: worker })
      .answer(
        { case: "$old", seat: "$worker", payload: { text: "1,204 EUR" } },
        { expect: { states: { $old: "drafted" } } },
      )
      .adopt(
        { spec: compile(version(cfg.name, taskV2)) },
        { expect: { trail: { scope: "step", contains: [{ kind: "spec-adopted" }] } } },
      )
      .answer(
        { case: "$old", seat: "$worker", payload: { _tag: "Confirm" } },
        { expect: { states: { $old: "done" } } },
      )
      .open("$new", { protocol: taskV2, data: { what: "Sum the refunds." } })
      .answer(
        { case: "$new", seat: "$worker", payload: { text: "88 EUR" } },
        { expect: { states: { $new: "done" }, phases: { $new: "closed" } } },
      )
      .build(),
  ],
});

export const { declare, call } = versions;

import { describe, expect, it } from "vitest";
import { bindCase, scenario } from "../src/scenario.js";
import {
  answer,
  compile,
  contract,
  defineClass,
  fields,
  installation,
  openChild,
  protocol,
  protocolRef,
  role,
  step,
  t,
} from "../src/spec.js";
import { admitWithTelar, runScenarioWithTelar } from "./telar-bin.js";

const nonEmpty = t.string({ nonEmpty: true });
const lead = role("lead", { view: "all" });
const worker = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [lead, worker] });
const data = fields({ title: nonEmpty });
const note = contract("note", { note: nonEmpty });
const withdraw = { roles: [lead], states: ["open", "asked"] } as const;

const outcome = protocol("outcome", {
  states: ["open", "asked", "done"],
  start: "open",
  final: ["done"],
  data,
  withdraw,
  children: [protocolRef("escalation")],
  steps: [
    step("ask", { from: "open", to: "asked", needs: [answer(lead, note)] }),
    step("finish", { from: "asked", to: "done", needs: [answer(lead, note)] }),
  ],
});

function escalationUnder(target: string) {
  return protocol("escalation", {
    states: ["open", "asked", "done"],
    start: "open",
    final: ["done"],
    data,
    withdraw,
    steps: [
      step("ask", {
        from: "open",
        to: "asked",
        needs: [answer(worker, note)],
        then: [
          openChild(protocolRef("outcome"), {
            for: lead,
            under: protocolRef(target),
            data: { title: data.title },
          }),
        ],
      }),
      step("close", { from: "asked", to: "done", needs: [answer(lead, note)] }),
    ],
  });
}

function talkWith(target: string) {
  const escalation = escalationUnder(target);
  const talk = protocol("talk", {
    states: ["open", "done"],
    start: "open",
    final: ["done"],
    data,
    children: [outcome],
    steps: [step("wrap", { from: "open", to: "done", needs: [answer(lead, note)] })],
  });
  return {
    talk,
    escalation,
    inst: installation({
      name: "under-proof",
      roles: [lead, worker],
      classes: [ops],
      root: talk,
      protocols: [talk, outcome, escalation],
      roster: {
        seating: {},
        bindings: { lead: { by: "all" }, worker: { by: "all" } },
        caps: {},
        grants: {},
      },
    }),
  };
}

function treeInstallation() {
  const group = protocol("group", {
    states: ["open", "done"],
    start: "open",
    final: ["done"],
    data,
    children: [protocolRef("group"), protocolRef("escalation"), protocolRef("outcome")],
    steps: [step("wrap", { from: "open", to: "done", needs: [answer(lead, note)] })],
  });
  const leaf = protocol("outcome", {
    states: ["open", "done"],
    start: "open",
    final: ["done"],
    data,
    steps: [step("finish", { from: "open", to: "done", needs: [answer(lead, note)] })],
  });
  const escalation = escalationUnder("group");
  const talk = protocol("talk", {
    states: ["open", "done"],
    start: "open",
    final: ["done"],
    data,
    children: [group],
    steps: [step("wrap", { from: "open", to: "done", needs: [answer(lead, note)] })],
  });
  return {
    talk,
    group,
    leaf,
    escalation,
    inst: installation({
      name: "under-tree-proof",
      roles: [lead, worker],
      classes: [ops],
      root: talk,
      protocols: [talk, group, leaf, escalation],
      roster: {
        seating: {},
        bindings: { lead: { by: "all" }, worker: { by: "all" } },
        caps: {},
        grants: {},
      },
    }),
  };
}

const world = { clockStart: "2026-01-01T00:00:00Z" } as const;
const ASK = { note: "needs a decision" };

function survives(id: string, title: string, withdrawn: "$e" | "$o1") {
  const { talk, escalation, inst } = talkWith("talk");
  return scenario({ id, title, stories: ["story-1"], spec: inst, world })
    .open("$t", { protocol: talk, data: { title: "conversation" } })
    .open("$o1", { protocol: outcome, parent: "$t", data: { title: "first" } })
    .open("$e", { protocol: escalation, parent: "$o1", data: { title: "escalation" } })
    .bindSeat("$w", { binding: "all", role: worker })
    .bindSeat("$l", { binding: "all", role: lead })
    .answer(
      { case: "$e", seat: "$w", payload: ASK },
      {
        bind: { $o2: bindCase(outcome, { parent: "$t" }) },
        expect: {
          states: { $e: "asked", $o2: "open" },
          phases: { $o2: "open" },
          trail: { contains: [{ kind: "case-opened", case: "$o2", parent: "$t" }] },
        },
      },
    )
    .withdraw(
      { case: withdrawn, seat: "$l", reason: "superseded" },
      {
        expect: {
          phases:
            withdrawn === "$e"
              ? { $e: "cancelled", $o1: "open", $o2: "open", $t: "open" }
              : { $o1: "cancelled", $e: "cancelled", $o2: "open", $t: "open" },
          trail: { absent: [{ kind: "case-cancelled", case: "$o2" }] },
        },
      },
    )
    .build();
}

describe("openChild under: the opened case attaches under the nearest open ancestor protocol", () => {
  it("survives withdraw of the case whose step opened it", () => {
    const out = runScenarioWithTelar(
      survives("under/withdraw-opener", "withdraw the opener", "$e"),
    );
    expect(out).toContain("PASSED");
    expect(out).toContain("replay ok");
  });

  it("survives withdraw of an intermediate ancestor below the attach target", () => {
    const out = runScenarioWithTelar(
      survives("under/withdraw-ancestor", "withdraw the ancestor", "$o1"),
    );
    expect(out).toContain("PASSED");
    expect(out).toContain("replay ok");
  });

  it("picks the nearest open ancestor when the protocol nests in itself", () => {
    const { talk, group, leaf, escalation, inst } = treeInstallation();
    const sc = scenario({
      id: "under/nearest",
      title: "nearest ancestor",
      stories: ["story-1"],
      spec: inst,
      world,
    })
      .open("$t", { protocol: talk, data: { title: "root" } })
      .open("$g1", { protocol: group, parent: "$t", data: { title: "outer" } })
      .open("$g2", { protocol: group, parent: "$g1", data: { title: "inner" } })
      .open("$e", { protocol: escalation, parent: "$g2", data: { title: "esc" } })
      .bindSeat("$w", { binding: "all", role: worker })
      .answer(
        { case: "$e", seat: "$w", payload: ASK },
        {
          bind: { $o: bindCase(leaf, { parent: "$g2" }) },
          expect: {
            phases: { $o: "open" },
            trail: {
              contains: [{ kind: "case-opened", case: "$o", parent: "$g2" }],
              absent: [{ kind: "case-opened", case: "$o", parent: "$g1" }],
            },
          },
        },
      )
      .build();
    expect(runScenarioWithTelar(sc)).toContain("replay ok");
  });
});

describe("openChild under: wire form and admission", () => {
  it("lowers under to the wire and does not add the opened protocol to the declaring protocol's children", () => {
    const compiled = compile(talkWith("talk").inst);
    const effect = compiled.protocols["escalation"]?.steps[0]?.then?.[0];
    expect(effect).toMatchObject({ kind: "open-child", protocol: "outcome", under: "talk" });
    expect(compiled.protocols["escalation"]?.children).toEqual([]);
    expect(() => admitWithTelar(compiled)).not.toThrow();
  });

  it("omits under from the wire when not set", () => {
    const plain = protocol("plain", {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data,
      children: [outcome],
      steps: [
        step("go", {
          from: "open",
          to: "done",
          needs: [answer(lead, note)],
          then: [openChild(outcome, { for: lead, data: { title: data.title } })],
        }),
      ],
    });
    const compiled = compile(
      installation({
        name: "plain-proof",
        roles: [lead, worker],
        classes: [ops],
        root: plain,
        protocols: [
          plain,
          outcome,
          protocol("escalation", {
            states: ["open", "done"],
            start: "open",
            final: ["done"],
            data,
            steps: [step("x", { from: "open", to: "done" })],
          }),
        ],
        roster: {
          seating: {},
          bindings: { lead: { by: "all" }, worker: { by: "all" } },
          caps: {},
          grants: {},
        },
      }),
    );
    const effect = compiled.protocols["plain"]?.steps[0]?.then?.[0];
    expect(effect).toBeDefined();
    expect(effect).not.toHaveProperty("under");
  });

  it.each([
    ["an unknown protocol", "ghost"],
    ["a protocol that is not an ancestor of the declaring protocol", "outcome"],
  ])("refuses under naming %s", (_label, target) => {
    expect(() => admitWithTelar(compile(talkWith(target).inst))).toThrow();
  });
});

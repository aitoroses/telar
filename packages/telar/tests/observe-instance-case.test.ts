import { describe, expect, it } from "vitest";
import { checkObserver } from "../src/contract.js";
import {
  SpecCompileError,
  compile,
  defineClass,
  fakeFiles,
  fakeRead,
  fields,
  installation,
  protocol,
  role,
  step,
  type GranteeGrantsDecl,
  type InstanceCaseStatus,
  type WorldPowers,
} from "../src/spec.js";
import { INSTANCE_CASE_OBSERVER_ID, instanceCaseObserver } from "../src/std.js";

function readWorld(
  instanceCases: Readonly<Record<string, Readonly<Record<string, InstanceCaseStatus>>>>,
): WorldPowers {
  return {
    roots: {},
    files: fakeFiles(),
    read: fakeRead({ instanceCases }),
    process: () => {
      throw new Error("unexpected process call");
    },
    network: () => {
      throw new Error("unexpected network call");
    },
  };
}

describe("instanceCaseObserver", () => {
  it("satisfies checkObserver including ungranted GRANT_REFUSED and evidence shape", () => {
    const violations = checkObserver(instanceCaseObserver, {
      params: {
        instance: "spoke",
        case: "c-000001",
        failStates: ["escalated", "waiting-on-you"],
      },
      invalidParams: [
        { params: { instance: "", case: "c-000001" }, path: ["instance"] },
        { params: { instance: "../escape", case: "c-000001" }, path: ["instance"] },
        { params: { instance: "Spoke", case: "c-000001" }, path: ["instance"] },
        { params: { instance: "spoke_1", case: "c-000001" }, path: ["instance"] },
        { params: { instance: "spoke\u0085", case: "c-000001" }, path: ["instance"] },
        { params: { instance: "spoke", case: "" }, path: ["case"] },
        { params: { instance: "spoke", case: "c-000001", donePhases: [] }, path: ["donePhases"] },
        {
          params: { instance: "spoke", case: "c-000001", donePhases: ["open"] },
          path: ["donePhases", "0"],
        },
        {
          params: { instance: "spoke", case: "c-000001", failStates: [""] },
          path: ["failStates", "0"],
        },
        { params: { instance: "spoke", case: "c-000001", extra: true }, path: ["extra"] },
      ],
      cases: [
        {
          check: "instance.case",
          args: {},
          powers: readWorld({}),
          ok: null,
        },
        {
          check: "instance.case",
          args: {},
          powers: readWorld({
            spoke: { "c-000001": { exists: true, phase: "open", state: "working", waitingOn: [] } },
          }),
          ok: null,
        },
        {
          check: "instance.case",
          args: {},
          powers: readWorld({
            spoke: {
              "c-000001": { exists: true, phase: "open", state: "escalated", waitingOn: ["user"] },
            },
          }),
          ok: false,
        },
        {
          check: "instance.case",
          args: {},
          powers: readWorld({
            spoke: {
              "c-000001": {
                exists: true,
                phase: "open",
                state: "waiting-on-you",
                waitingOn: ["user"],
              },
            },
          }),
          ok: false,
        },
        {
          check: "instance.case",
          args: {},
          powers: readWorld({
            spoke: { "c-000001": { exists: true, phase: "closed", state: "done", waitingOn: [] } },
          }),
          ok: true,
        },
        {
          check: "instance.case",
          args: {},
          powers: readWorld({
            spoke: {
              "c-000001": { exists: true, phase: "cancelled", state: "aborted", waitingOn: [] },
            },
          }),
          ok: true,
        },
      ],
    });
    expect(violations).toEqual([]);
  });

  it("supports args fallback, custom donePhases, and returns evidence refs", () => {
    expect(instanceCaseObserver.id).toBe(INSTANCE_CASE_OBSERVER_ID);
    const closed = instanceCaseObserver.dispatch(
      {
        observer: INSTANCE_CASE_OBSERVER_ID,
        check: "instance.case",
        args: { instance: "telar", case: "c-000012", failStates: ["escalated"] },
        params: {},
      },
      readWorld({
        telar: { "c-000012": { exists: true, phase: "closed", state: "merged", waitingOn: [] } },
      }),
    );
    expect(closed).toEqual({
      ok: true,
      evidence: {
        refs: [
          { kind: "instance-case", id: "telar/c-000012" },
          { kind: "case-phase", id: "closed" },
          { kind: "case-state", id: "merged" },
        ],
      },
    });

    const cancelledWhenClosedOnly = instanceCaseObserver.dispatch(
      {
        observer: INSTANCE_CASE_OBSERVER_ID,
        check: "instance.case",
        args: {},
        params: { instance: "telar", case: "c-000012", donePhases: ["closed"] },
      },
      readWorld({
        telar: {
          "c-000012": { exists: true, phase: "cancelled", state: "cancelled", waitingOn: [] },
        },
      }),
    );
    expect(cancelledWhenClosedOnly).toEqual({ ok: null });
  });

  it("compiles roster.grants.instances and rejects invalid entries", () => {
    const lead = role("lead", { view: "all" });
    const ops = defineClass("ops", { authorized: [lead] });
    const work = protocol("work", {
      data: fields({}),
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      steps: [step("finish", { from: "open", to: "done", needs: [], then: [] })],
    });
    const compileGrants = (grants: GranteeGrantsDecl) =>
      compile(
        installation({
          name: "hub",
          roles: [lead],
          classes: [ops],
          root: work,
          protocols: [work],
          roster: {
            seating: {},
            caps: {},
            grants: { "telar.std": grants },
          },
        }),
      );

    const okSpec = compileGrants({ instances: ["*", "telar"] });
    expect(okSpec.roster.grants["telar.std"]?.instances).toEqual(["*", "telar"]);

    const emptySpec = compileGrants({ instances: [] });
    expect(emptySpec.roster.grants["telar.std"]?.instances).toBeUndefined();

    for (const bad of [
      "",
      "../escape",
      "a/b",
      "a\\b",
      "telar*",
      "a\nb",
      "Telar",
      "TEAM",
      "team_1",
      "team.prod",
      "1team",
      "-team",
      "telar\u0085",
      "telar\u009b",
    ]) {
      expect(() => compileGrants({ instances: [bad] })).toThrow(SpecCompileError);
    }
  });
});

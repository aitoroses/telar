import { describe, expect, it } from "vitest";
import {
  answer,
  contract,
  defineClass,
  defineInstallation,
  fields,
  installation,
  mergeSeating,
  protocol,
  role,
  RuntimeError,
  step,
  t,
  type Profile,
  type Seating,
} from "../src/spec.js";
import { ACP_RUNTIME_ID, acpRuntime } from "../src/std.js";

describe("mergeSeating", () => {
  it("inherits reply wake policy across runtime selection and respects an explicit opt-out", () => {
    const defaults = { roles: { lead: { wakeOnReply: true } } };
    expect(mergeSeating(defaults, { roles: { lead: { manual: true } } })?.roles?.["lead"]).toEqual({
      wakeOnReply: true,
      manual: true,
    });
    expect(
      mergeSeating(defaults, { roles: { lead: { wakeOnReply: false } } })?.roles?.["lead"]
        ?.wakeOnReply,
    ).toBe(false);
  });
  it("mergeSeating clears inherited runner or profile on role override", () => {
    const profile: Profile = {
      runtime: ACP_RUNTIME_ID,
      account: "acct-1",
      cfg: { executable: "agy" },
    };
    const toProfile = mergeSeating(
      {
        roles: {
          reviewer: { runner: "acme/runner/legacy/1", options: { model: "old" } },
        },
      },
      {
        roles: {
          reviewer: { mode: "turn", profile },
        },
      },
    );
    expect(toProfile?.roles?.["reviewer"]).toEqual({ mode: "turn", profile });

    const toRunner = mergeSeating(
      {
        roles: {
          reviewer: { mode: "turn", profile },
        },
      },
      {
        roles: {
          reviewer: { runner: "acme/runner/legacy/1", options: { model: "new" } },
        },
      },
    );
    expect(toRunner?.roles?.["reviewer"]).toEqual({
      runner: "acme/runner/legacy/1",
      options: { model: "new" },
    });
  });

  it("types and builds seating.roles.<role>.profiles and refuses setting both profile and profiles", () => {
    const p1: Profile = {
      runtime: ACP_RUNTIME_ID,
      account: "acct-1",
      cfg: { executable: "agy", args: ["acp"] },
    };
    const p2: Profile = {
      runtime: ACP_RUNTIME_ID,
      account: "acct-2",
      cfg: { executable: "agy", args: ["acp"] },
    };
    const seating: Seating = {
      roles: {
        reviewer: { mode: "turn", profiles: [p1, p2] },
      },
    };
    const reviewer = role("reviewer", { view: "all" });
    const ops = defineClass("ops", { authorized: [reviewer] });
    const verdict = contract("verdict", {});
    const review = protocol("review", {
      data: fields({ title: t.string({ nonEmpty: true }) }),
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      steps: [step("finish", { from: "open", to: "done", needs: [answer(reviewer, verdict)] })],
    });
    const inst = defineInstallation({
      name: "acme",
      runtimes: [acpRuntime],
      spec: () =>
        installation({
          name: "acme",
          roles: [reviewer],
          classes: [ops],
          protocols: [review],
          root: review,
          roster: { seating: {}, caps: {} },
        }),
    });

    const configured = inst.config({ name: "acme", seating });
    expect(configured.seating?.roles?.["reviewer"]?.profiles).toEqual([p1, p2]);

    const overridden = mergeSeating(
      { roles: { reviewer: { mode: "turn", profile: p1 } } },
      { roles: { reviewer: { profiles: [p1, p2] } } },
    );
    expect(overridden?.roles?.["reviewer"]).toEqual({ mode: "turn", profiles: [p1, p2] });

    const backToSingle = mergeSeating(
      { roles: { reviewer: { mode: "turn", profiles: [p1, p2] } } },
      { roles: { reviewer: { profile: p2 } } },
    );
    expect(backToSingle?.roles?.["reviewer"]).toEqual({ mode: "turn", profile: p2 });

    const bothTyped: Seating = {
      roles: {
        // @ts-expect-error cannot set both profile and profiles on one role
        reviewer: { mode: "turn", profile: p1, profiles: [p1, p2] },
      },
    };
    expect(() => inst.config({ name: "acme", seating: bothTyped })).toThrow(RuntimeError);
    expect(() =>
      mergeSeating(undefined, {
        roles: { reviewer: { profile: p1, profiles: [p1, p2] } },
      }),
    ).toThrow(/cannot set both profile and profiles/);
    expect(() => {
      Reflect.apply(mergeSeating, undefined, [
        undefined,
        { roles: { reviewer: { profiles: [] } } },
      ]);
    }).toThrow(/must be a non-empty array/);
  });
});

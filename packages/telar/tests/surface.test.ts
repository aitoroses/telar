import { describe, expect, it } from "vitest";

import {
  answer,
  contract,
  defineClass,
  defineInstallation,
  defineSurface,
  fields,
  installation,
  isValidSurfaceId,
  protocol,
  role,
  step,
  SurfaceError,
  t,
  type AnySurface,
  type Profile,
  type StandardSchema,
} from "../src/spec.js";
import {
  ACP_RUNTIME_ID,
  TERMINAL_SURFACE_ID,
  acpRuntime,
  terminalSurface,
  type AcpRuntimeCfg,
} from "../src/std.js";

const seat = {
  installation: "acme",
  seat: "s-000001",
  role: "reviewer",
  binding: { kind: "case", case_id: "c-000001" },
} as const;

function acme(extra: { runtimes?: boolean; surfaces?: readonly AnySurface[] } = {}) {
  const reviewer = role("reviewer", { view: "all" });
  const review = protocol("review", {
    data: fields({ title: t.string({ nonEmpty: true }) }),
    states: ["open", "done"],
    start: "open",
    final: ["done"],
    steps: [
      step("finish", { from: "open", to: "done", needs: [answer(reviewer, contract("e", {}))] }),
    ],
  });
  return defineInstallation({
    name: "acme",
    ...(extra.runtimes ? { runtimes: [acpRuntime] } : {}),
    ...(extra.surfaces ? { surfaces: extra.surfaces } : {}),
    spec: () =>
      installation({
        name: "acme",
        roles: [reviewer],
        classes: [defineClass("ops", { authorized: [reviewer] })],
        protocols: [review],
        root: review,
        roster: { seating: {}, caps: {} },
      }),
  });
}

const call = (inst: ReturnType<typeof acme>, point: string, args: unknown) =>
  inst.call({ type: "call", id: "1", point, args });

describe("SurfacePlugin SDK and terminalSurface", () => {
  it("checks surface ids and terminal cfg", () => {
    expect(isValidSurfaceId(TERMINAL_SURFACE_ID)).toBe(true);
    expect(isValidSurfaceId("acme/surface/custom/1")).toBe(true);
    expect(isValidSurfaceId("acme/runtime/acp/1")).toBe(false);
    expect(terminalSurface.admitCfg({}).ok).toBe(true);
    expect(terminalSurface.admitCfg({ extra: 1 }).ok).toBe(false);
    expect(terminalSurface.admitCfg(undefined).ok).toBe(true);
    expect(terminalSurface.admitCfg(null).ok).toBe(false);
    const schema: StandardSchema<Record<string, never>> = {
      "~standard": { version: 1, vendor: "x", validate: () => ({ value: {} }) },
    };
    expect(() =>
      defineSurface({
        id: "acme/surface/Bad/1",
        cfg: schema,
        inbox: () => [],
        attach: ({ resumeCmd }) => ({ mode: "inherited-tty", command: resumeCmd }),
      }),
    ).toThrow(SurfaceError);
  });

  it("projects the telar.status/2 inbox and hands the resume command to the terminal", () => {
    const items = terminalSurface.inbox({
      cfg: {},
      status: {
        yourTurn: [
          { case: "c-000001", instance: "acme", state: "open", title: "Review", roles: ["lead"] },
        ],
        stuck: [
          { case: "c-000002", instance: "acme", state: "open", title: "Fix", role: "builder" },
        ],
      },
    });
    expect(items).toEqual([
      expect.objectContaining({ kind: "yourTurn", case: "c-000001", roles: ["lead"] }),
      expect.objectContaining({ kind: "stuck", case: "c-000002", roles: ["builder"] }),
    ]);
    const spec = terminalSurface.attach({
      cfg: {},
      seat,
      session: "sess-1",
      workspace: "/ws",
      resumeCmd: { executable: "cli", args: ["--resume", "sess-1"] },
    });
    expect(spec).toEqual({
      mode: "inherited-tty",
      command: { executable: "cli", args: ["--resume", "sess-1"], cwd: "/ws" },
    });
  });

  it("projects every open question after the case rows, keeping its id, text and time", () => {
    const ask = { seat: "s-000003", role: "lead", question: "Which branch?", askedAtMs: 7 };
    const items = terminalSurface.inbox({
      cfg: {},
      status: {
        yourTurn: [{ case: "c-000001", state: "open", title: "Review", roles: ["lead"] }],
        instances: [
          {
            name: "acme",
            heldSeats: [{ role: "lead", case: "c-000001", surface: TERMINAL_SURFACE_ID }],
            inbox: [
              { ...ask, id: "f-000010", cases: ["c-000001"] },
              { ...ask, id: "f-000011" },
            ],
          },
          { name: "beta" },
        ],
      },
    });
    const asked = { kind: "ask", instance: "acme", seat: "s-000003", roles: ["lead"] };
    expect(items.map((i) => i.kind)).toEqual(["yourTurn", "held", "ask", "ask"]);
    expect(items.slice(2)).toEqual([
      { ...asked, id: "f-000010", question: "Which branch?", askedAtMs: 7, cases: ["c-000001"] },
      { ...asked, id: "f-000011", question: "Which branch?", askedAtMs: 7 },
    ]);
  });

  it("gives every installation the terminal surface and resolves an absent surface to it", () => {
    const inst = acme();
    expect(call(inst, "install:surfaces", {})).toMatchObject({ value: [TERMINAL_SURFACE_ID] });
    expect(inst.declare.fills).toEqual(expect.arrayContaining(["surface:inbox", "surface:attach"]));
    const attach = call(inst, "surface:attach", {
      cfg: {},
      seat,
      session: "sess-9",
      workspace: "/ws",
      resumeCmd: { executable: "cli", args: ["sess-9"] },
    });
    expect(attach).toMatchObject({
      type: "answer",
      value: { mode: "inherited-tty", command: { executable: "cli", cwd: "/ws" } },
    });
    expect(call(inst, "surface:inbox", { surface: "acme/surface/none/1", cfg: {} })).toMatchObject({
      type: "error",
      code: "UNKNOWN_SURFACE",
    });
  });

  it("admits surface cfg and refuses a surface outside the installation's namespace", () => {
    const inst = acme({ surfaces: [terminalSurface] });
    expect(call(inst, "install:surfaces", {})).toMatchObject({ value: [TERMINAL_SURFACE_ID] });
    expect(
      call(inst, "install:surface-admit", { surface: TERMINAL_SURFACE_ID, cfg: {} }),
    ).toMatchObject({ value: { ok: true } });
    expect(
      call(inst, "install:surface-admit", { surface: TERMINAL_SURFACE_ID, cfg: { bad: 1 } }),
    ).toMatchObject({ value: { ok: false } });
    const foreign = defineSurface({
      id: "other/surface/bad/1",
      cfg: terminalSurface.cfg,
      inbox: () => [],
      attach: ({ resumeCmd }) => ({ mode: "inherited-tty", command: resumeCmd }),
    });
    expect(() => acme({ surfaces: [foreign] })).toThrow(SurfaceError);
  });
});

describe("RuntimePlugin resumeCmd", () => {
  const profile: Profile<AcpRuntimeCfg> = {
    runtime: ACP_RUNTIME_ID,
    account: "a1",
    cfg: { executable: "x", env: { FOO: "bar" }, resumeCmd: ["cli", "--resume", "{session}"] },
  };

  it("admits and expands acpRuntime's resumeCmd template", () => {
    expect(acpRuntime.admitCfg({ executable: "x", resumeCmd: [] }).ok).toBe(false);
    expect(acpRuntime.admitCfg({ executable: "x", resumeCmd: ["cli", "{session}"] }).ok).toBe(true);
    expect(acpRuntime.resumeCmd?.(profile, "sess-42", "/ws")).toEqual({
      executable: "cli",
      args: ["--resume", "sess-42"],
      env: { FOO: "bar" },
      cwd: "/ws",
    });
    expect(acpRuntime.resumeCmd?.({ ...profile, cfg: { executable: "x" } }, "s", "/ws")).toBe(
      undefined,
    );
  });

  it("answers runtime:resume-cmd through defineInstallation", () => {
    const inst = acme({ runtimes: true });
    expect(inst.declare.fills).toContain("runtime:resume-cmd");
    const args = { runtime: ACP_RUNTIME_ID, profile, session: "id$&tail$1", workspace: "/ws" };
    expect(call(inst, "runtime:resume-cmd", args)).toMatchObject({
      type: "answer",
      value: { executable: "cli", args: ["--resume", "id$&tail$1"], cwd: "/ws" },
    });
  });
});

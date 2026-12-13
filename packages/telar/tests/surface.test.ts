import { describe, expect, it } from "vitest";

import {
  answer,
  contract,
  defineClass,
  defineInstallation,
  defineRuntime,
  defineSurface,
  fakeFiles,
  fakeRead,
  fields,
  installation,
  isValidSurfaceId,
  PowerError,
  protocol,
  role,
  step,
  SurfaceError,
  t,
  type AnyRuntime,
  type AnySurface,
  type Profile,
  type RuntimePlugin,
  type StandardSchema,
  type WorldPowers,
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

function acme(extra: { runtimes?: readonly AnyRuntime[]; surfaces?: readonly AnySurface[] } = {}) {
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
    ...(extra.runtimes ? { runtimes: extra.runtimes } : {}),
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
    const inst = acme({ runtimes: [acpRuntime] });
    expect(inst.declare.fills).toContain("runtime:resume-cmd");
    const args = { runtime: ACP_RUNTIME_ID, profile, session: "id$&tail$1", workspace: "/ws" };
    expect(call(inst, "runtime:resume-cmd", args)).toMatchObject({
      type: "answer",
      value: { executable: "cli", args: ["--resume", "id$&tail$1"], cwd: "/ws" },
    });
  });
});

const resumeCfg: StandardSchema<Record<string, never>> = {
  "~standard": { version: 1, vendor: "acme", validate: () => ({ value: {} }) },
};
const resumePowers = (
  roots: () => Readonly<Record<string, string>>,
  title: string,
): WorldPowers => {
  const at = "2026-12-12T00:00:00.000Z";
  const c = { id: "c-000001", protocol: "p", parent: null, scope: null, state: "open" } as const;
  return {
    get roots() {
      return roots();
    },
    files: fakeFiles({}),
    process: () => ({ exitCode: 0, stdout: "", stderr: "", startedAt: at, endedAt: at }),
    network: () => ({ status: 200, headers: {}, body: "", startedAt: at, endedAt: at }),
    read: fakeRead({ cases: [{ ...c, phase: "open", data: { title } }] }),
  };
};
const resumeSeat = (binding: unknown) => ({
  installation: "acme",
  seat: "s-000001",
  role: "builder",
  binding,
});
const resumeFrame = (extra: Record<string, unknown> = {}) => ({
  runtime: "acme/runtime/ctx/1",
  profile: { runtime: "acme/runtime/ctx/1", account: "a1", cfg: {} },
  session: "sess-1",
  workspace: "/fallback",
  ...extra,
});
const deniedRoots = (): Readonly<Record<string, string>> => {
  throw new PowerError("GRANT_REFUSED", "roots not granted");
};
type ResumeHook = NonNullable<
  RuntimePlugin<"acme/runtime/ctx/1", Record<string, never>>["resumeCmd"]
>;

const recording = () => {
  const calls: Parameters<ResumeHook>[] = [];
  const rt = defineRuntime({
    id: "acme/runtime/ctx/1",
    modes: ["turn"],
    cfg: resumeCfg,
    start: () => ({ transport: "acp", executable: "x" }),
    outcome: () => ({ kind: "failed", reason: "unused" }),
    resumeCmd: (...args) => {
      calls.push(args);
      const ctx = args[3];
      const title = ctx?.powers.read.case("c-000001")?.data["title"];
      const cwd = ctx ? `${ctx.powers.roots["work"] ?? ""}/${String(title)}` : args[2];
      return { executable: "cli", args: [args[1]], cwd };
    },
  });
  return { rt, calls };
};

describe("runtime:resume-cmd context", () => {
  it("calls a hook with three arguments on a frame without seat", () => {
    const { rt, calls } = recording();
    expect(rt.dispatch("runtime:resume-cmd", resumeFrame())).toEqual({
      executable: "cli",
      args: ["sess-1"],
      cwd: "/fallback",
    });
    expect(calls.map((c) => c.length)).toEqual([3]);
  });

  it("gives a contextual hook a frozen seat with only read and roots, fresh per call", () => {
    const { rt, calls } = recording();
    const bindings = [
      { kind: "all" },
      { kind: "case", case_id: "c-000001" },
      { kind: "field", field: "repo", value: "app" },
      { kind: "ancestor", protocol: "outcome", case_id: "c-000001" },
    ];
    const spoofed = { process: () => "spoofed", roots: { work: "/spoofed" } };
    bindings.forEach((binding, i) => {
      const powers = resumePowers(() => ({ work: `/roots-${i}` }), `t${i}`);
      const res = rt.dispatch(
        "runtime:resume-cmd",
        resumeFrame({ seat: resumeSeat(binding), powers: spoofed }),
        powers,
      );
      expect(res).toMatchObject({ cwd: `/roots-${i}/t${i}` });
    });
    const contexts = calls.flatMap((c) => (c[3] ? [c[3]] : []));
    expect(contexts.map((c) => c.seat)).toEqual(bindings.map(resumeSeat));
    for (const ctx of contexts) {
      expect(Object.isFrozen(ctx) && Object.isFrozen(ctx.seat) && Object.isFrozen(ctx.powers)).toBe(
        true,
      );
      expect(Object.keys(ctx.powers)).toEqual(["read", "roots"]);
      expect(["process", "files", "network"].some((k) => k in ctx.powers)).toBe(false);
    }
    expect(new Set(contexts).size).toBe(4);
  });

  it("refuses a malformed seat with INVALID_INPUT before the hook", () => {
    const { rt, calls } = recording();
    const bad = [
      null,
      "s-000001",
      { ...resumeSeat({ kind: "all" }), installation: "" },
      { ...resumeSeat({ kind: "all" }), seat: "" },
      { ...resumeSeat({ kind: "all" }), role: 7 },
      resumeSeat({ kind: "case" }),
      resumeSeat({ kind: "bogus" }),
      resumeSeat(undefined),
    ];
    for (const s of bad) {
      expect(() => rt.dispatch("runtime:resume-cmd", resumeFrame({ seat: s }))).toThrow(
        expect.objectContaining({ code: "INVALID_INPUT" }),
      );
    }
    expect(calls).toEqual([]);
  });

  it("reads roots only when the hook uses them, so missing grants fail at use", () => {
    const legacy = defineRuntime({
      id: "acme/runtime/legacy/1",
      modes: ["turn"],
      cfg: resumeCfg,
      start: () => ({ transport: "acp", executable: "x" }),
      outcome: () => ({ kind: "failed", reason: "unused" }),
      resumeCmd: (_p, s, ws) => ({ executable: "cli", args: [s], cwd: ws }),
    });
    const framed = resumeFrame({ seat: resumeSeat({ kind: "all" }) });
    expect(
      legacy.dispatch("runtime:resume-cmd", framed, resumePowers(deniedRoots, "x")),
    ).toMatchObject({
      cwd: "/fallback",
    });
    const { rt } = recording();
    expect(() => rt.dispatch("runtime:resume-cmd", framed, resumePowers(deniedRoots, "x"))).toThrow(
      expect.objectContaining({ code: "GRANT_REFUSED" }),
    );
  });

  it("returns null when the hook is absent or gives no command", () => {
    const base = {
      modes: ["turn"] as const,
      cfg: resumeCfg,
      start: () => ({ transport: "acp" as const, executable: "x" }),
      outcome: () => ({ kind: "failed" as const, reason: "unused" }),
    };
    const absent = defineRuntime({ ...base, id: "acme/runtime/absent/1" });
    const none = defineRuntime({ ...base, id: "acme/runtime/none/1", resumeCmd: () => undefined });
    const framed = resumeFrame({ seat: resumeSeat({ kind: "all" }) });
    for (const rt of [absent, none]) {
      expect(rt.dispatch("runtime:resume-cmd", resumeFrame())).toBeNull();
      expect(
        rt.dispatch(
          "runtime:resume-cmd",
          framed,
          resumePowers(() => ({}), "x"),
        ),
      ).toBeNull();
    }
  });
});

const callFrame = (runtime: string, cfgValue: unknown, extra: Record<string, unknown> = {}) => ({
  runtime,
  profile: { runtime, account: "a1", cfg: cfgValue },
  session: "id$&tail$1",
  workspace: "/ws",
  ...extra,
});

describe("runtime:resume-cmd context through defineInstallation", () => {
  const base = {
    modes: ["turn"] as const,
    cfg: resumeCfg,
    start: () => ({ transport: "acp" as const, executable: "x" }),
    outcome: () => ({ kind: "failed" as const, reason: "unused" }),
  };
  const contextual = defineRuntime({
    ...base,
    id: "acme/runtime/ctx/1",
    resumeCmd: (_p, s, ws, ctx) => ({
      executable: "cli",
      args: [s, ...Object.keys(ctx?.powers ?? {})],
      cwd: ctx ? `${ws}/${ctx.seat.seat}` : ws,
    }),
  });
  const absent = defineRuntime({ ...base, id: "acme/runtime/absent/1" });
  const inst = acme({ runtimes: [acpRuntime, contextual, absent] });
  const acpCfg = { executable: "x", resumeCmd: ["cli", "--resume", "{session}"] };

  it("runs a three-argument hook on a seat frame and a contextual hook with the seat", () => {
    expect(
      call(inst, "runtime:resume-cmd", callFrame(ACP_RUNTIME_ID, acpCfg, { seat })),
    ).toMatchObject({
      type: "answer",
      value: { executable: "cli", args: ["--resume", "id$&tail$1"], cwd: "/ws" },
    });
    expect(call(inst, "runtime:resume-cmd", callFrame(contextual.id, {}, { seat }))).toMatchObject({
      type: "answer",
      value: { args: ["id$&tail$1", "read", "roots"], cwd: "/ws/s-000001" },
    });
    expect(call(inst, "runtime:resume-cmd", callFrame(contextual.id, {}))).toMatchObject({
      type: "answer",
      value: { args: ["id$&tail$1"], cwd: "/ws" },
    });
  });

  it("answers null without a hook and refuses a malformed seat", () => {
    expect(call(inst, "runtime:resume-cmd", callFrame(absent.id, {}, { seat }))).toMatchObject({
      type: "answer",
      value: null,
    });
    const bad = { ...seat, binding: { kind: "case" } };
    expect(
      call(inst, "runtime:resume-cmd", callFrame(contextual.id, {}, { seat: bad })),
    ).toMatchObject({
      type: "error",
      code: "INVALID_INPUT",
    });
  });
});

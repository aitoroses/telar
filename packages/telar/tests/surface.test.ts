import { describe, expect, it } from "vitest";

import {
  answer,
  CONVERSATION_FORMAT,
  contract,
  decodeConversationFrame,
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
  type ConversationBinding,
  type ConversationDirection,
  type ConversationItem,
  type SurfaceFocusSpec,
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

function focusing(value: unknown): () => SurfaceFocusSpec;
function focusing(value: unknown) {
  return () => value;
}
function projecting(value: unknown): () => readonly ConversationItem[];
function projecting(value: unknown) {
  return () => value;
}
function legacySurface(value: unknown): AnySurface;
function legacySurface(value: unknown) {
  return value;
}
function surfaceInput(value: unknown): Parameters<typeof defineSurface>[0];
function surfaceInput(value: unknown) {
  return value;
}
const binding: ConversationBinding = {
  instance: "acme",
  surface: "acme/surface/chat/1",
  seat: "s-000001",
  generation: "g-1",
};
const chatSeat = { installation: "acme", seat: "s-000001", role: "reviewer" } as const;
const focused: { readonly seat: object; readonly binding: object }[] = [];
const chat = defineSurface({
  id: "acme/surface/chat/1",
  mode: "conversation",
  conversation: 1,
  cfg: terminalSurface.cfg,
  inbox: () => [],
  attach: (i) => {
    focused.push(i);
    return { mode: "conversation" };
  },
});
const forwarded = defineSurface({
  id: "acme/surface/tty/1",
  cfg: terminalSurface.cfg,
  inbox: terminalSurface.inbox,
  attach: terminalSurface.attach,
});
const wrapped = defineSurface({
  id: "acme/surface/wrap/1",
  cfg: terminalSurface.cfg,
  inbox: terminalSurface.inbox,
  attach: (i) => terminalSurface.attach({ ...i, workspace: `${i.workspace}/wrapped` }),
});
const resume = { executable: "cli", args: ["sess-9"] };
const terminalArgs = { cfg: {}, seat, session: "sess-9", workspace: "/ws", resumeCmd: resume };

describe("surface mode is chosen at declaration", () => {
  it("defaults an unmarked or forwarded declaration to inherited-tty and admits each mode", () => {
    expect([terminalSurface.mode, forwarded.mode, chat.mode]).toEqual([
      "inherited-tty",
      "inherited-tty",
      "conversation",
    ]);
    const inst = acme({ surfaces: [chat, forwarded] });
    for (const [s, mode] of [
      [chat.id, "conversation"],
      [forwarded.id, "inherited-tty"],
      [undefined, "inherited-tty"],
    ] as const) {
      expect(call(inst, "install:surface-admit", { surface: s, cfg: {} })).toMatchObject({
        value: { ok: true, mode },
      });
    }
    const viaWrap = call(acme({ surfaces: [wrapped] }), "surface:attach", {
      ...terminalArgs,
      surface: wrapped.id,
    });
    expect(viaWrap).toMatchObject({ value: { command: { cwd: "/ws/wrapped" } } });
    expect(call(inst, "surface:attach", { ...terminalArgs, surface: forwarded.id })).toMatchObject({
      value: { mode: "inherited-tty", command: { executable: "cli", cwd: "/ws" } },
    });
  });

  it("refuses an unsupported mode or conversation version at declaration", () => {
    const base = { id: "acme/surface/x/1", cfg: terminalSurface.cfg, inbox: () => [] };
    for (const bad of [
      {
        ...base,
        mode: "conversation",
        conversation: 2,
        attach: focusing({ mode: "conversation" }),
      },
      { ...base, mode: "conversation", attach: focusing({ mode: "conversation" }) },
      { ...base, mode: "chat", conversation: 1, attach: focusing({ mode: "conversation" }) },
      { ...base, conversation: 1, attach: focusing({ mode: "conversation" }) },
    ]) {
      expect(() => defineSurface(surfaceInput(bad))).toThrow(
        expect.objectContaining({ code: "INVALID_SURFACE" }),
      );
    }
  });

  it("hands a conversation surface only cfg, seat and binding, and returns a focus intent", () => {
    focused.length = 0;
    const inst = acme({ surfaces: [chat] });
    const args = { surface: chat.id, cfg: {}, seat: chatSeat, binding };
    expect(call(inst, "surface:attach", args)).toEqual({
      type: "answer",
      id: "1",
      value: { mode: "conversation" },
    });
    expect(focused).toEqual([{ cfg: {}, seat: chatSeat, binding }]);
    const [got] = focused;
    expect([got, got?.seat, got?.binding].every((o) => Object.isFrozen(o))).toBe(true);
    expect(got?.seat).not.toBe(chatSeat);
  });

  it("refuses command-shaped, stale or malformed conversation input before the callback", () => {
    focused.length = 0;
    const inst = acme({ surfaces: [chat] });
    const ok = { surface: chat.id, cfg: {}, seat: chatSeat, binding };
    for (const [args, code] of [
      [{ ...ok, resumeCmd: resume }, "INVALID_INPUT"],
      [{ ...ok, workspace: "/ws" }, "INVALID_INPUT"],
      [{ ...ok, session: "sess-9" }, "INVALID_INPUT"],
      [{ ...ok, seat }, "INVALID_INPUT"],
      [{ ...ok, seat: { ...chatSeat, role: "" } }, "INVALID_INPUT"],
      [{ ...ok, binding: { ...binding, generation: " " } }, "INVALID_INPUT"],
      [{ ...ok, binding: { ...binding, extra: 1 } }, "INVALID_INPUT"],
      [{ ...ok, binding: { ...binding, surface: "acme/surface/other/1" } }, "INVALID_INPUT"],
      [{ ...ok, binding: { ...binding, seat: "s-000002" } }, "INVALID_INPUT"],
      [{ ...ok, binding: { ...binding, instance: "beta" } }, "INVALID_INPUT"],
      [{ ...ok, cfg: { bad: 1 } }, "INVALID_SURFACE"],
    ] as const) {
      expect(call(inst, "surface:attach", args)).toMatchObject({ type: "error", code });
    }
    expect(focused).toEqual([]);
    const v1 = { ...terminalArgs, binding };
    expect(call(inst, "surface:attach", v1)).toMatchObject({ code: "INVALID_INPUT" });
  });

  it("refuses a binding before dispatching to an unmarked plugin from an older SDK", () => {
    const calls: unknown[] = [];
    const old = legacySurface({
      id: "acme/surface/old/1",
      admitCfg: terminalSurface.admitCfg,
      dispatch: (_point: string, args: unknown) => {
        calls.push(args);
        return { mode: "inherited-tty", command: { ...resume, cwd: "/ws" } };
      },
    });
    const inst = acme({ surfaces: [old] });
    const admitted = call(inst, "install:surface-admit", { surface: old.id, cfg: {} });
    expect(admitted).toEqual({ type: "answer", id: "1", value: { ok: true, surface: old.id } });
    const v1 = { ...terminalArgs, surface: old.id, binding: { ...binding, surface: old.id } };
    expect(call(inst, "surface:attach", v1)).toMatchObject({
      type: "error",
      code: "INVALID_INPUT",
    });
    expect(calls).toEqual([]);
    expect(call(inst, "surface:attach", { ...terminalArgs, surface: old.id })).toMatchObject({
      type: "answer",
      value: { mode: "inherited-tty", command: { executable: "cli", cwd: "/ws" } },
    });
    expect(calls).toHaveLength(1);
  });

  it("refuses a conversation callback result that is not exactly a focus intent", () => {
    for (const res of [
      { mode: "inherited-tty", command: resume },
      { mode: "conversation", command: resume },
      { mode: "conversation", binding },
      Promise.resolve({ mode: "conversation" }),
    ]) {
      const s = defineSurface({
        id: "acme/surface/chat/1",
        mode: "conversation",
        conversation: 1,
        cfg: terminalSurface.cfg,
        inbox: () => [],
        attach: focusing(res),
      });
      const out = call(acme({ surfaces: [s] }), "surface:attach", {
        surface: s.id,
        cfg: {},
        seat: chatSeat,
        binding,
      });
      expect(out).toMatchObject({ type: "error", code: "INVALID_SURFACE" });
    }
  });
});

const head = { format: CONVERSATION_FORMAT, ...binding };
const cursor = { epoch: "e-1", offset: 3 };
const item = { id: "m-1", order: 0, revision: 1, role: "user", text: "héllo 👋" };
const toClient: readonly Record<string, unknown>[] = [
  { kind: "focus", requestId: "r-1" },
  { kind: "snapshot", requestId: "r-1", cursor, items: [item], complete: true },
  { kind: "snapshot", requestId: "r-1", cursor, items: [], complete: false },
  { kind: "upsert", cursor, item: { ...item, role: "assistant", revision: 2 } },
  { kind: "activity", state: "idle" },
  { kind: "activity", state: "running", attemptId: "a-1" },
  { kind: "activity", state: "held" },
  { kind: "status", requestId: "r-2", state: "pending" },
  { kind: "status", requestId: "r-2", state: "indeterminate" },
  { kind: "status", requestId: "r-2", state: "settled", workId: "w-1" },
  { kind: "inbox", questions: [{ id: "f-000010", question: "Which branch?" }] },
];
const bothWays: readonly Record<string, unknown>[] = [
  { kind: "error", code: "REFUSED", requestId: "r-1" },
  { kind: "error", code: "CAPABILITY_UNAVAILABLE", requestId: "r-2" },
];
const hostOnlyErrors: readonly Record<string, unknown>[] = [
  { kind: "error", code: "STALE_BINDING" },
  { kind: "error", code: "REFUSED" },
];
const toHost: readonly Record<string, unknown>[] = [
  { kind: "register", requestId: "r-1" },
  { kind: "register", requestId: "r-1", cursor },
  { kind: "ack", requestId: "r-1", cursor },
  { kind: "submit", requestId: "r-3", text: "go on" },
  { kind: "interrupt", requestId: "r-4", attemptId: "a-1" },
  { kind: "request-status", requestId: "r-3" },
  { kind: "reply", requestId: "r-5", askId: "f-000010", text: "main" },
];
const decode = (
  frame: unknown,
  direction: ConversationDirection = "host-to-client",
  b: ConversationBinding = binding,
) =>
  decodeConversationFrame(typeof frame === "string" ? frame : JSON.stringify(frame), {
    binding: b,
    direction,
  });

const refused = (f: unknown, code: string, b?: ConversationBinding) => {
  const res = decode(f, "client-to-host", b);
  expect(res).toMatchObject({ ok: false, code });
  expect(JSON.stringify(res)).not.toContain("secret-text");
};

const wire = (offset: string, order = "0", revision = "1") =>
  `{"format":"${CONVERSATION_FORMAT}","kind":"upsert","instance":"acme","surface":"acme/surface/chat/1","seat":"s-000001","generation":"g-1","cursor":{"epoch":"e","offset":${offset}},"item":{"id":"m","order":${order},"revision":${revision},"role":"user","text":"v1.5 -3 2e9 {\\"a\\":1}"}}`;

describe("telar.conversation/1 frames", () => {
  it("decodes every frame kind in its own direction and refuses the other", () => {
    for (const [frames, dir, other] of [
      [toClient, "host-to-client", "client-to-host"],
      [toHost, "client-to-host", "host-to-client"],
    ] as const) {
      for (const f of frames) {
        const got = decode({ ...head, ...f }, dir);
        expect(got).toEqual({ ok: true, frame: { ...head, ...f } });
        expect(got.ok && Object.isFrozen(got.frame)).toBe(true);
        expect(decode({ ...head, ...f }, other)).toMatchObject({ code: "WRONG_DIRECTION" });
      }
    }
    for (const f of bothWays) {
      for (const dir of ["host-to-client", "client-to-host"] as const) {
        expect(decode({ ...head, ...f }, dir)).toEqual({ ok: true, frame: { ...head, ...f } });
      }
    }
    for (const f of hostOnlyErrors) {
      expect(decode({ ...head, ...f }, "host-to-client")).toMatchObject({ ok: true });
      expect(decode({ ...head, ...f }, "client-to-host")).toMatchObject({
        ok: false,
        code: "INVALID_FRAME",
      });
    }
    const kinds = new Set([...toClient, ...toHost, ...bothWays].map((f) => f["kind"]));
    expect(kinds.size).toBe(13);
  });

  it("refuses malformed encodings and sizes as INVALID_FRAME", () => {
    const ok = JSON.stringify({ ...head, kind: "submit", requestId: "r", text: "" });
    const room = 1_048_576 - Buffer.byteLength(ok);
    for (const unit of ["€", "aé€🚀"]) {
      const width = Buffer.byteLength(unit);
      const text = unit.repeat(Math.floor(room / width)) + "a".repeat(room % width);
      const frame = JSON.stringify({ ...head, kind: "submit", requestId: "r", text });
      expect(Buffer.byteLength(frame)).toBe(1_048_576);
      expect(decode(frame, "client-to-host")).toMatchObject({ ok: true });
      refused({ ...head, kind: "submit", requestId: "r", text: text + "a" }, "INVALID_FRAME");
    }
    for (const raw of [
      "",
      ok.replace("{", "{\n"),
      `${ok}\n`,
      `${ok.slice(0, -1)},\n"x":1}`,
      ok.replace('"text":""', `"text":"${String.fromCharCode(0xd800)}"`),
      ok.replace('"text":""', '"text":"\\ud800"'),
      ok.replace('"text":""', '"text":"a","text":"b"'),
      ok.replace('"kind":"submit"', '"kind":"focus","kind":"submit"'),
      ok.replace('"requestId":"r"', '"requestId":"r","\\u0072equestId":"s"'),
      "not json",
      "[1]",
      "null",
    ]) {
      expect(decode(raw, "client-to-host")).toMatchObject({ ok: false, code: "INVALID_FRAME" });
    }
  });

  it("refuses bad fields, versions and bindings without echoing the payload", () => {
    const submit = { ...head, kind: "submit", requestId: "r-1", text: "secret-text" };
    refused({ ...submit, format: "telar.conversation/2" }, "UNSUPPORTED_VERSION");
    refused({ ...submit, format: "telar.conversation/0" }, "UNSUPPORTED_VERSION");
    refused({ ...submit, format: "other/1" }, "INVALID_FRAME");
    refused({ ...submit, kind: "focus-all" }, "INVALID_FRAME");
    refused({ ...submit, kind: "__proto__" }, "INVALID_FRAME");
    refused({ ...submit, extra: 1 }, "INVALID_FRAME");
    refused({ ...submit, requestId: " " }, "INVALID_FRAME");
    refused({ ...submit, text: "" }, "INVALID_FRAME");
    refused({ ...submit, seat: undefined }, "STALE_BINDING");
    refused({ ...head, kind: "register", requestId: "r", generation: undefined }, "STALE_BINDING");
    refused({ ...head, kind: "register", requestId: "r", generation: 1 }, "STALE_BINDING");
    refused({ ...submit, generation: "g-0" }, "STALE_BINDING");
    refused({ ...submit, instance: "beta" }, "STALE_BINDING");
    refused({ ...submit, surface: "acme/surface/other/1" }, "STALE_BINDING");
    refused({ ...submit, seat: "s-000002" }, "STALE_BINDING");
    refused(submit, "STALE_BINDING", { ...binding, generation: "" });
    refused(
      { ...head, kind: "ack", requestId: "r", cursor: { epoch: "e", offset: -1 } },
      "INVALID_FRAME",
    );
    refused(
      { ...head, kind: "ack", requestId: "r", cursor: { epoch: "e", offset: 2 ** 53 } },
      "INVALID_FRAME",
    );
    refused(
      { ...head, kind: "ack", requestId: "r", cursor: { epoch: "", offset: 1 } },
      "INVALID_FRAME",
    );
    refused({ ...head, kind: "register", requestId: "r", cursor: null }, "INVALID_FRAME");
    refused({ ...head, kind: "interrupt", requestId: "r" }, "INVALID_FRAME");
  });

  it("recognizes only own root keys and refuses prototype and extra keys as INVALID_FRAME", () => {
    const validFrames: readonly (readonly [string, ConversationDirection])[] = [
      [JSON.stringify({ ...head, kind: "register", requestId: "€" }), "client-to-host"],
      [JSON.stringify({ ...head, kind: "ack", requestId: "€", cursor }), "client-to-host"],
      [JSON.stringify({ ...head, kind: "focus", requestId: "f-1" }), "host-to-client"],
      [
        JSON.stringify({ ...head, kind: "error", code: "CONFLICT", requestId: "€" }),
        "host-to-client",
      ],
    ];
    for (const [raw, dir] of validFrames) {
      expect(decode(raw, dir)).toMatchObject({ ok: true });
      const prefix = raw.slice(0, -1);
      for (const key of ["constructor", "toString", "valueOf", "__proto__", "extra"]) {
        for (const val of ["1", '"x"']) {
          const res = decode(`${prefix},"${key}":${val}}`, dir);
          expect(res).toMatchObject({ ok: false, code: "INVALID_FRAME" });
          if (!res.ok) expect(res.message).not.toContain("€");
        }
      }
    }
  });

  it("refuses counter tokens that are not plain integers before they can round", () => {
    expect(decode(wire("9007199254740991"))).toMatchObject({ ok: true });
    for (const [offset, order, revision] of [
      ["1.00000000000000001"],
      ["9007199254740991.1"],
      ["9007199254740992"],
      ["1e2"],
      ["1.0"],
      ["-0"],
      ["01"],
      ["1", "0.0"],
      ["1", "0", "2E0"],
    ]) {
      expect(decode(wire(offset ?? "", order, revision))).toMatchObject({
        ok: false,
        code: "INVALID_FRAME",
      });
    }
  });

  it("refuses inconsistent host frames and unordered or invalid items", () => {
    const bad = [
      { kind: "activity", state: "running" },
      { kind: "activity", state: "idle", attemptId: "a-1" },
      { kind: "activity", state: "held", attemptId: "a-1" },
      { kind: "status", requestId: "r", state: "settled" },
      { kind: "status", requestId: "r", state: "pending", workId: "w-1" },
      { kind: "status", requestId: "r", state: "done" },
      { kind: "error", code: "SOMETHING" },
      { kind: "upsert", cursor, item: { ...item, role: "system" } },
      { kind: "upsert", cursor, item: { ...item, path: "/x" } },
      { kind: "upsert", cursor, item: { ...item, revision: 1.5 } },
      { kind: "snapshot", requestId: "r", cursor, items: [item, item], complete: true },
      {
        kind: "snapshot",
        requestId: "r",
        cursor,
        items: [item, { ...item, id: "m-2" }],
        complete: true,
      },
      { kind: "snapshot", requestId: "r", cursor, items: [item], complete: "yes" },
      { kind: "inbox", questions: [{ id: "", question: "q" }] },
    ];
    for (const f of bad) {
      expect(decode({ ...head, ...f })).toMatchObject({ ok: false, code: "INVALID_FRAME" });
    }
  });
});

const noIterator = () => {
  const out = holes(1, []);
  Object.defineProperty(out, Symbol.iterator, { value: [][Symbol.iterator].bind([]) });
  return out;
};
const holes = (length: number, xs: readonly unknown[], gap = 0) => {
  const out: unknown[] = [];
  out.length = length;
  xs.forEach((x, i) => {
    if (i !== gap) out[i] = x;
  });
  return out;
};
type HistoryHook = NonNullable<
  RuntimePlugin<"acme/runtime/hist/1", Record<string, never>>["history"]
>;
const historyRuntime = (history?: HistoryHook) =>
  defineRuntime({
    id: "acme/runtime/hist/1",
    modes: ["turn"],
    cfg: resumeCfg,
    start: () => ({ transport: "acp", executable: "x" }),
    outcome: () => ({ kind: "failed", reason: "unused" }),
    ...(history ? { history } : {}),
  });
const historyArgs = (extra: Record<string, unknown> = {}) =>
  callFrame(
    "acme/runtime/hist/1",
    {},
    {
      context: { cwd: "/work/c-000001" },
      transcript: "native text",
      ...extra,
    },
  );

describe("runtime:history", () => {
  it("returns exactly the entries it validated, read once", () => {
    let reads = 0;
    const shifty = {
      id: "m-1",
      order: 0,
      revision: 1,
      role: "user",
      get text() {
        reads += 1;
        return reads === 1 ? "first" : String.fromCharCode(0xd800);
      },
    };
    const inst = acme({ runtimes: [historyRuntime(projecting([shifty]))] });
    expect(call(inst, "runtime:history", historyArgs())).toEqual({
      type: "answer",
      id: "1",
      value: [{ id: "m-1", order: 0, revision: 1, role: "user", text: "first" }],
    });
    expect(reads).toBe(1);
  });

  it("projects host-read text through a pure hook into frozen public items", () => {
    const seen: unknown[][] = [];
    const rt = historyRuntime((...a) => {
      seen.push(a);
      return [
        { id: "m-1", order: 0, revision: 1, role: "user", text: "hi" },
        { id: "m-2", order: 4, revision: 1, role: "assistant", text: "hello" },
      ];
    });
    const inst = acme({ runtimes: [rt] });
    expect(inst.declare.fills).toContain("runtime:history");
    const out = call(inst, "runtime:history", historyArgs());
    expect(out).toMatchObject({ type: "answer", value: [{ id: "m-1" }, { id: "m-2" }] });
    expect(seen).toEqual([
      [{ session: "id$&tail$1", cwd: "/work/c-000001", transcript: "native text" }],
    ]);
    expect(Object.isFrozen(seen[0]?.[0])).toBe(true);
    const empty = acme({ runtimes: [historyRuntime(() => [])] });
    expect(call(empty, "runtime:history", historyArgs())).toEqual({
      type: "answer",
      id: "1",
      value: [],
    });
  });

  it("refuses visibly when no runtime supports history, even an old dispatcher", () => {
    expect(acme({ runtimes: [acpRuntime] }).declare.fills).toContain("runtime:history");
    const { id: _i, admitCfg: _a, dispatch: _d, history: _h, ...rest } = acpRuntime;
    const bare = defineRuntime({ ...rest, id: "acme/runtime/bare/1" });
    const plain = acme({ runtimes: [bare] });
    expect(plain.declare.fills).not.toContain("runtime:history");
    const args = { ...historyArgs(), runtime: bare.id };
    expect(call(plain, "runtime:history", args)).toMatchObject({ code: "HISTORY_UNSUPPORTED" });
    const calls: string[] = [];
    const old: AnyRuntime = {
      id: "acme/runtime/old/1",
      modes: ["turn"],
      admitCfg: () => ({ ok: true, value: {} }),
      dispatch: (pt) => {
        calls.push(pt);
        return { usage: { input: 1, output: 1 } };
      },
    };
    const inst = acme({ runtimes: [old] });
    expect(inst.declare.fills).not.toContain("runtime:history");
    const res = call(inst, "runtime:history", { ...historyArgs(), runtime: old.id });
    expect(res).toMatchObject({ type: "error", code: "HISTORY_UNSUPPORTED" });
    expect(calls).toEqual([]);
    expect(() => historyRuntime().dispatch("runtime:history", historyArgs())).toThrow(
      expect.objectContaining({ code: "HISTORY_UNSUPPORTED" }),
    );
  });

  it("refuses malformed input and invalid or asynchronous results", () => {
    const inst = acme({ runtimes: [historyRuntime(() => [])] });
    for (const extra of [
      { context: { cwd: "work" } },
      { context: { cwd: "/work/../etc" } },
      { context: { cwd: "/work/" } },
      { context: undefined },
      { transcript: undefined },
      { session: "" },
      { session: "   " },
    ]) {
      expect(call(inst, "runtime:history", historyArgs(extra))).toMatchObject({
        code: "INVALID_INPUT",
      });
    }
    const good = { id: "m-1", order: 0, revision: 1, role: "user", text: "hi" };
    for (const res of [
      Promise.resolve([]),
      [{ ...good, path: "/secret" }],
      [{ ...good, role: "tool" }],
      [good, { ...good, id: "m-0", order: 0 }],
      holes(1, []),
      noIterator(),
      holes(3, [good, undefined, { ...good, id: "m-2", order: 2 }], 1),
      [{ ...good, text: `a${String.fromCharCode(0xd800)}` }],
      [{ ...good, id: String.fromCharCode(0xdc00) }],
      { items: [] },
    ]) {
      const bad = acme({ runtimes: [historyRuntime(projecting(res))] });
      expect(call(bad, "runtime:history", historyArgs())).toMatchObject({
        code: "INVALID_HISTORY",
      });
    }
  });
});

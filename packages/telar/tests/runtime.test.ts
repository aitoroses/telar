import { execFileSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  readFileSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  answer,
  contract,
  defineClass,
  defineInstallation,
  defineRuntime,
  fakeFiles,
  fakeRead,
  defineSurface,
  fields,
  installation,
  isValidRuntimeId,
  isValidSurfaceId,
  mergeSeating,
  protocol,
  role,
  RuntimeError,
  step,
  SurfaceError,
  t,
  type Profile,
  type Seating,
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
import { PACKAGE_ROOT, telarBinary, withScratchDir } from "./telar-bin.js";

describe("RuntimePlugin SDK and acpRuntime", () => {
  it("validates runtime ids and cfg schemas", () => {
    expect(isValidRuntimeId(ACP_RUNTIME_ID)).toBe(true);
    expect(isValidRuntimeId("acme/runtime/custom/1")).toBe(true);
    expect(isValidRuntimeId("acme/runner/fake/1")).toBe(false);

    const bad = acpRuntime.admitCfg({ executable: "" });
    expect(bad.ok).toBe(false);

    const unknown = acpRuntime.admitCfg({ executable: "agy", bogus: true });
    expect(unknown.ok).toBe(false);

    const ok = acpRuntime.admitCfg({
      executable: "agy",
      args: ["acp"],
      pricing: { "model-a": { input: 2, output: 10, cacheRead: 0.5, cacheWrite: 3 } },
      transcriptDir: "/tmp/transcripts",
    });
    expect(ok.ok).toBe(true);
  });

  it("prices _meta.quota.model_usage across every model entry and ignores top-level usage", () => {
    const profile: Profile<AcpRuntimeCfg> = {
      runtime: ACP_RUNTIME_ID,
      account: "acct-1",
      cfg: {
        executable: "fake-acp",
        pricing: {
          "model-primary": { input: 10, output: 30, cacheRead: 1, cacheWrite: 12.5 },
          "model-aux": { input: 1, output: 5 },
        },
      },
    };
    const out = acpRuntime.outcome({
      profile,
      session: "sess-1",
      text: "done",
      currentModel: "model-primary",
      promptResult: {
        stopReason: "end_turn",
        usage: { inputTokens: 999999, outputTokens: 999999 },
        _meta: {
          quota: {
            model_usage: [
              {
                model: "model-primary",
                token_count: {
                  inputTokens: 1000,
                  outputTokens: 500,
                  cachedInputTokens: 2000,
                  cachedWriteTokens: 400,
                },
              },
              {
                model: "model-aux",
                token_count: {
                  inputTokens: 2000,
                  outputTokens: 100,
                  cachedInputTokens: 0,
                  cachedWriteTokens: 0,
                },
              },
            ],
          },
        },
      },
    });
    expect(out.kind).toBe("done");
    if (out.kind !== "done") return;
    expect(out.session).toBe("sess-1");
    expect(out.usage).toEqual({
      input: 3000,
      output: 600,
      cacheRead: 2000,
      cacheWrite: 400,
    });
    expect(out.costUsd).toBeCloseTo(0.0345, 10);
  });

  it("prices top-level usage at currentModelId when _meta.quota.model_usage is absent", () => {
    const profile: Profile<AcpRuntimeCfg> = {
      runtime: ACP_RUNTIME_ID,
      account: "acct-2",
      cfg: {
        executable: "agy",
        args: ["acp"],
        pricing: {
          "model-x": { input: 3, output: 15, cacheRead: 0.5 },
        },
      },
    };
    const out = acpRuntime.outcome({
      profile,
      session: "sess-2",
      text: "ok",
      currentModel: "model-x[high]",
      promptResult: {
        stopReason: "end_turn",
        usage: {
          inputTokens: 10000,
          cachedReadTokens: 20000,
          outputTokens: 1000,
          thoughtTokens: 400,
        },
      },
    });
    expect(out.kind).toBe("done");
    if (out.kind !== "done") return;
    expect(out.usage).toEqual({
      input: 10000,
      output: 1000,
      cacheRead: 20000,
      thought: 400,
    });
    expect(out.costUsd).toBeCloseTo(0.055, 10);
  });

  it("returns failed outcome on error and supports optional transcriptPath", () => {
    const profile: Profile<AcpRuntimeCfg> = {
      runtime: ACP_RUNTIME_ID,
      account: "acct-1",
      cfg: { executable: "agy", transcriptDir: "/var/transcripts/" },
    };
    const failed = acpRuntime.outcome({
      profile,
      session: "sess-err",
      text: "",
      error: "adapter crashed",
    });
    expect(failed).toEqual({ kind: "failed", session: "sess-err", reason: "adapter crashed" });
    expect(acpRuntime.transcriptPath?.(profile, "sess-err", "/ws")).toBe(
      "/var/transcripts/sess-err.jsonl",
    );
  });

  it("classifies non-success ACP stopReason values as failed while retaining usage and cost", () => {
    const profile: Profile<AcpRuntimeCfg> = {
      runtime: ACP_RUNTIME_ID,
      account: "acct-1",
      cfg: { executable: "agy", pricing: { "model-a": { input: 2, output: 10 } } },
    };
    for (const stopReason of ["cancelled", "refusal", "max_tokens"] as const) {
      const bare = acpRuntime.dispatch("runtime:outcome", {
        profile,
        session: "sess-stop",
        text: "partial",
        promptResult: { stopReason },
      });
      expect(bare).toEqual({
        kind: "failed",
        session: "sess-stop",
        reason: `ACP stopReason: ${stopReason}`,
      });

      const billed = acpRuntime.dispatch("runtime:outcome", {
        profile,
        session: "sess-stop",
        text: "partial",
        currentModel: "model-a",
        promptResult: { stopReason, usage: { inputTokens: 500, outputTokens: 200 } },
      });
      expect(billed).toEqual({
        kind: "failed",
        session: "sess-stop",
        reason: `ACP stopReason: ${stopReason}`,
        usage: { input: 500, output: 200 },
        costUsd: 0.003,
      });
    }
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

  it("classifies explicit rate-limit stopReasons and errors into limited with retryAfter", () => {
    const profile: Profile<AcpRuntimeCfg> = {
      runtime: ACP_RUNTIME_ID,
      account: "acct-1",
      cfg: { executable: "agy" },
    };
    const fromStop = acpRuntime.outcome({
      profile,
      session: "sess-lim",
      text: "",
      promptResult: {
        stopReason: "rate_limited",
        retryAfter: "2026-12-12T04:00:00Z",
        reason: "account quota reached",
      },
    });
    expect(fromStop).toEqual({
      kind: "limited",
      session: "sess-lim",
      retryAfter: "2026-12-12T04:00:00Z",
      reason: "account quota reached",
    });

    const pricedProfile: Profile<AcpRuntimeCfg> = {
      runtime: ACP_RUNTIME_ID,
      account: "acct-1",
      cfg: { executable: "agy", pricing: { "model-a": { input: 2, output: 10 } } },
    };
    const fromStopWithUsage = acpRuntime.outcome({
      profile: pricedProfile,
      session: "sess-lim-usage",
      text: "",
      currentModel: "model-a",
      promptResult: {
        stopReason: "rate_limited",
        retryAfter: "2026-12-12T04:00:00Z",
        reason: "account quota reached",
        usage: { inputTokens: 500, outputTokens: 100 },
      },
    });
    expect(fromStopWithUsage).toEqual({
      kind: "limited",
      session: "sess-lim-usage",
      retryAfter: "2026-12-12T04:00:00Z",
      reason: "account quota reached",
      usage: { input: 500, output: 100 },
      costUsd: 0.002,
    });

    const fromErr = acpRuntime.outcome({
      profile,
      session: "sess-lim-2",
      text: "",
      error: "ACP_RPC_ERROR: 429 Too Many Requests (retryAfter: 2026-12-12T04:05:00Z)",
    });
    expect(fromErr).toEqual({
      kind: "limited",
      session: "sess-lim-2",
      retryAfter: "2026-12-12T04:05:00Z",
      reason: "ACP_RPC_ERROR: 429 Too Many Requests (retryAfter: 2026-12-12T04:05:00Z)",
    });

    const fromStructured = acpRuntime.dispatch("runtime:outcome", {
      profile,
      session: "sess-lim-3",
      text: "",
      error: "Request failed",
      rpcError: {
        code: 429,
        message: "Request failed",
        data: { retryAfter: "2026-12-12T04:10:00Z" },
      },
    });
    expect(fromStructured).toEqual({
      kind: "limited",
      session: "sess-lim-3",
      retryAfter: "2026-12-12T04:10:00Z",
      reason: "Request failed",
    });

    const fromStructuredUsage = acpRuntime.dispatch("runtime:outcome", {
      profile: pricedProfile,
      session: "sess-lim-4",
      text: "",
      currentModel: "model-a",
      error: "ACP_RPC_ERROR[429]: Too Many Requests",
      rpcError: {
        code: 429,
        message: "Too Many Requests",
        data: {
          retryAfter: "2026-12-12T04:15:00Z",
          usage: { inputTokens: 500, outputTokens: 100 },
        },
      },
    });
    expect(fromStructuredUsage).toEqual({
      kind: "limited",
      session: "sess-lim-4",
      retryAfter: "2026-12-12T04:15:00Z",
      reason: "ACP_RPC_ERROR[429]: Too Many Requests",
      usage: { input: 500, output: 100 },
      costUsd: 0.002,
    });

    const fromFlatErrorData = acpRuntime.dispatch("runtime:outcome", {
      profile: pricedProfile,
      session: "sess-lim-5",
      text: "",
      currentModel: "model-a",
      error: "ACP_RPC_ERROR[429]: Too Many Requests",
      rpcError: {
        code: 429,
        message: "Too Many Requests",
        data: {
          retryAfter: "2026-12-12T04:20:00Z",
          inputTokens: 500,
          outputTokens: 100,
        },
      },
    });
    expect(fromFlatErrorData).toEqual({
      kind: "limited",
      session: "sess-lim-5",
      retryAfter: "2026-12-12T04:20:00Z",
      reason: "ACP_RPC_ERROR[429]: Too Many Requests",
      usage: { input: 500, output: 100 },
      costUsd: 0.002,
    });
  });

  it("wires runtimes into defineInstallation call dispatch", () => {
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

    expect(inst.declare.fills).toContain("runtime:start");
    expect(inst.declare.fills).toContain("runtime:outcome");
    expect(inst.declare.fills).toContain("runtime:transcript-path");
    expect(inst.declare.fills).toContain("runtime:end");

    const listed = inst.call({ type: "call", id: "1", point: "install:runtimes", args: {} });
    expect(listed).toEqual({ type: "answer", id: "1", value: [ACP_RUNTIME_ID] });

    const admitOk = inst.call({
      type: "call",
      id: "2",
      point: "install:runtime-admit",
      args: { runtime: ACP_RUNTIME_ID, mode: "turn", cfg: { executable: "agy" } },
    });
    expect(admitOk).toEqual({ type: "answer", id: "2", value: { ok: true } });

    const admitBadMode = inst.call({
      type: "call",
      id: "3",
      point: "install:runtime-admit",
      args: { runtime: ACP_RUNTIME_ID, mode: "live", cfg: { executable: "agy" } },
    });
    expect(admitBadMode.type).toBe("answer");
    if (admitBadMode.type === "answer") {
      expect(admitBadMode.value).toMatchObject({ ok: false });
    }

    const tp = inst.call({
      type: "call",
      id: "4",
      point: "runtime:transcript-path",
      args: {
        runtime: ACP_RUNTIME_ID,
        profile: {
          runtime: ACP_RUNTIME_ID,
          account: "a1",
          cfg: { executable: "agy", transcriptDir: "/t" },
        },
        session: "s-1",
        workspace: "/ws",
      },
    });
    expect(tp).toEqual({ type: "answer", id: "4", value: { path: "/t/s-1.jsonl" } });

    const askedOutcome = inst.call({
      type: "call",
      id: "5",
      point: "runtime:outcome",
      args: {
        runtime: ACP_RUNTIME_ID,
        profile: {
          runtime: ACP_RUNTIME_ID,
          account: "a1",
          cfg: {
            executable: "agy",
            model: "m1",
            pricing: { m1: { input: 2, output: 10 } },
          },
        },
        session: "s-1",
        text: "partial",
        asked: "Which target branch?",
        promptResult: {
          stopReason: "cancelled",
          usage: { inputTokens: 1000, outputTokens: 200 },
        },
      },
    });
    expect(askedOutcome).toEqual({
      type: "answer",
      id: "5",
      value: {
        kind: "asked",
        session: "s-1",
        question: "Which target branch?",
        usage: { input: 1000, output: 200 },
        costUsd: 0.004,
      },
    });
    const cancelledOutcome = inst.call({
      type: "call",
      id: "6",
      point: "runtime:outcome",
      args: {
        runtime: ACP_RUNTIME_ID,
        profile: {
          runtime: ACP_RUNTIME_ID,
          account: "a1",
          cfg: { executable: "agy", model: "m1", pricing: { m1: { input: 2, output: 10 } } },
        },
        session: "s-1",
        text: "partial",
        cancelled: true,
        promptResult: {
          stopReason: "cancelled",
          usage: { inputTokens: 1000, outputTokens: 200 },
        },
      },
    });
    expect(cancelledOutcome).toEqual({
      type: "answer",
      id: "6",
      value: {
        kind: "cancelled",
        session: "s-1",
        usage: { input: 1000, output: 200 },
        costUsd: 0.004,
      },
    });

    const schema: StandardSchema<Record<string, never>> = {
      "~standard": { version: 1, vendor: "other", validate: () => ({ value: {} }) },
    };
    const foreign = defineRuntime({
      id: "other/runtime/bad/1",
      modes: ["turn"],
      cfg: schema,
      start: () => ({ transport: "acp", executable: "x" }),
      outcome: () => ({ kind: "failed", reason: "no" }),
    });
    expect(() =>
      defineInstallation({
        name: "acme",
        runtimes: [foreign],
        spec: () =>
          installation({
            name: "acme",
            roles: [reviewer],
            classes: [ops],
            protocols: [review],
            root: review,
            roster: { seating: {}, caps: {} },
          }),
      }),
    ).toThrow(RuntimeError);
  });

  it("short-circuits absent end before cfg validation on runtime:end", () => {
    let validations = 0;
    const strictSchema: StandardSchema<{ readonly executable: string }> = {
      "~standard": {
        version: 1,
        vendor: "acme",
        validate(raw) {
          validations += 1;
          if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
            return { issues: [{ path: [], message: "expected object" }] };
          }
          const exe: unknown = Reflect.get(raw, "executable");
          if (typeof exe !== "string" || "obsolete" in raw) {
            return { issues: [{ path: ["obsolete"], message: "obsolete cfg field" }] };
          }
          return { value: { executable: exe } };
        },
      },
    };
    const noEnd = defineRuntime({
      id: "acme/runtime/no-end/1",
      modes: ["turn"],
      cfg: strictSchema,
      start: ({ profile }) => ({ transport: "acp", executable: profile.cfg.executable }),
      outcome: () => ({ kind: "failed", reason: "unused" }),
    });
    const fakePowers: WorldPowers = {
      roots: {},
      files: fakeFiles({}),
      process: () => ({
        exitCode: 0,
        stdout: "",
        stderr: "",
        startedAt: "2026-12-12T00:00:00.000Z",
        endedAt: "2026-12-12T00:00:00.000Z",
      }),
      network: () => ({
        status: 200,
        headers: {},
        body: "",
        startedAt: "2026-12-12T00:00:00.000Z",
        endedAt: "2026-12-12T00:00:00.000Z",
      }),
      read: fakeRead({}),
    };

    const res = noEnd.dispatch(
      "runtime:end",
      {
        runtime: noEnd.id,
        profile: { runtime: noEnd.id, account: "acct-old", cfg: { obsolete: true } },
        workspace: "/ws",
        seat: { installation: "acme", seat: "s-000001", role: "worker", binding: { kind: "all" } },
      },
      fakePowers,
    );
    expect(res).toEqual({});
    expect(validations).toBe(0);

    const endCalls: {
      readonly account: string;
      readonly session: string | undefined;
      readonly workspace: string;
      readonly seat: string;
      readonly hasPowers: boolean;
    }[] = [];
    const withEnd = defineRuntime({
      id: "acme/runtime/with-end/1",
      modes: ["turn"],
      cfg: strictSchema,
      start: ({ profile }, powers) => ({
        transport: "acp",
        executable: profile.cfg.executable,
        promptPrefix: `roots=${String(Object.keys(powers.roots).length)}`,
      }),
      outcome: () => ({ kind: "failed", reason: "unused" }),
      end: ({ profile, session, workspace, seat }, powers) => {
        endCalls.push({
          account: profile.account,
          session,
          workspace,
          seat: seat.seat,
          hasPowers:
            typeof powers.process === "function" && typeof powers.files.read === "function",
        });
      },
    });

    const startSpec = withEnd.dispatch(
      "runtime:start",
      {
        runtime: withEnd.id,
        session: "new",
        profile: { runtime: withEnd.id, account: "acct-1", cfg: { executable: "agy" } },
        workspace: "/ws",
        prompt: "go",
        seat: { installation: "acme", seat: "s-000001", role: "worker", binding: { kind: "all" } },
      },
      fakePowers,
    );
    expect(startSpec).toEqual({
      transport: "acp",
      executable: "agy",
      promptPrefix: "roots=0",
    });

    withEnd.dispatch(
      "runtime:end",
      {
        runtime: withEnd.id,
        profile: { runtime: withEnd.id, account: "acct-1", cfg: { executable: "agy" } },
        workspace: "/ws",
        seat: { installation: "acme", seat: "s-000001", role: "worker", binding: { kind: "all" } },
      },
      fakePowers,
    );
    expect(endCalls).toEqual([
      {
        account: "acct-1",
        session: undefined,
        workspace: "/ws",
        seat: "s-000001",
        hasPowers: true,
      },
    ]);
  });

  it("tears down failover profiles on runtime:end using each profile's own SessionRef", () => {
    const bin = telarBinary();
    withScratchDir("telar-ts-failover-end-", (dir) => {
      const teamDir = join(dir, "team");
      mkdirSync(join(teamDir, "node_modules"), { recursive: true });
      symlinkSync(PACKAGE_ROOT, join(teamDir, "node_modules", "telar"));
      const env = {
        ...process.env,
        XDG_CONFIG_HOME: join(dir, "xdg-cfg"),
        XDG_DATA_HOME: join(dir, "xdg-data"),
        XDG_STATE_HOME: join(dir, "xdg-state"),
      };
      const fakeAcp = join(dir, "fake-acp.mjs");
      writeFileSync(
        fakeAcp,
        `#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { createInterface } from "node:readline";
const mode = process.argv[2];
const ansFile = process.argv[3];
const send = (obj) => process.stdout.write(JSON.stringify(obj) + "\\n");
for await (const raw of createInterface({ input: process.stdin })) {
  if (!raw.trim()) continue;
  const msg = JSON.parse(raw);
  if (msg.method === "initialize") {
    send({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: 1, agentCapabilities: { loadSession: true } } });
  } else if (msg.method === "session/new") {
    if (mode === "fail-before-session") {
      send({ jsonrpc: "2.0", id: msg.id, error: { code: 429, message: "rate_limited", data: { retryAfter: "2099-01-01T00:00:00Z" } } });
      continue;
    }
    send({ jsonrpc: "2.0", id: msg.id, result: { sessionId: mode === "limited" ? "sess-p1" : "sess-p2", models: { currentModelId: "m1" } } });
  } else if (msg.method === "session/prompt") {
    if (mode === "limited") {
      send({ jsonrpc: "2.0", id: msg.id, result: { stopReason: "rate_limited", retryAfter: "2099-01-01T00:00:00Z", reason: "quota" } });
      continue;
    }
    writeFileSync(ansFile, "{}", "utf8");
    execFileSync(process.env.TELAR_BIN, ["answer", "c-000001", ansFile], { stdio: "pipe" });
    send({ jsonrpc: "2.0", id: msg.id, result: { stopReason: "end_turn", usage: { inputTokens: 1000, outputTokens: 200 } } });
  }
}
`,
        "utf8",
      );
      chmodSync(fakeAcp, 0o755);
      writeFileSync(
        join(teamDir, "installation.ts"),
        `import { answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
import { acpRuntime, type AcpRuntimeCfg } from "telar/std";
const worker = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [worker] });
const empty = contract("empty", {});
const task = protocol("task", { data: fields({ title: t.string({ nonEmpty: true }) }), states: ["open", "done"], start: "open", final: ["done"], steps: [step("done", { from: "open", to: "done", needs: [answer(worker, empty)] })] });
const schema: StandardSchema<AcpRuntimeCfg> = acpRuntime.cfg;
const tracked = defineRuntime({
  id: "acme/runtime/tracked/1",
  modes: ["turn"],
  cfg: schema,
  start: (input, powers) => acpRuntime.start({ ...input, profile: { runtime: acpRuntime.id, account: input.profile.account, cfg: input.profile.cfg } }, powers),
  outcome: (input) => acpRuntime.outcome({ ...input, profile: { runtime: acpRuntime.id, account: input.profile.account, cfg: input.profile.cfg } }),
  end({ profile, session, seat }, powers) {
    const prev = powers.files.read("logs", "end.jsonl") ?? "";
    powers.files.write("logs", "end.jsonl", prev + JSON.stringify({ account: profile.account, session: session ?? null, seat: seat.seat }) + "\\n");
  },
});
export const acme = defineInstallation({
  name: "acme",
  capabilities: ["files"],
  runtimes: [tracked],
  spec: () => installation({ name: "acme", roles: [worker], classes: [ops], protocols: [task], root: task, roster: { seating: {}, caps: {}, bindings: { worker: { by: "case" } }, grants: { acme: { roots: [{ root: "logs" }], files: [{ root: "logs", mode: "read-write" }] } } } }),
});
export const { declare, call } = acme;
`,
        "utf8",
      );
      execFileSync(bin, ["init", "./installation.ts"], { cwd: teamDir, env, stdio: "pipe" });
      const ansFile = join(dir, "ans.json");
      writeFileSync(
        join(teamDir, "telar.config.ts"),
        `import { acme } from "./installation.ts";
export default acme.config({
  name: "acme",
  initialCases: [{ kind: "open", protocol: "task", data: { title: "Failover teardown" } }],
  seating: {
    roles: {
      worker: {
        mode: "turn",
        profiles: [
          { runtime: "acme/runtime/tracked/1", account: "acct-unopened", cfg: { executable: ${JSON.stringify(process.execPath)}, args: [${JSON.stringify(fakeAcp)}, "fail-before-session", ${JSON.stringify(ansFile)}] } },
          { runtime: "acme/runtime/tracked/1", account: "acct-p1", cfg: { executable: ${JSON.stringify(process.execPath)}, args: [${JSON.stringify(fakeAcp)}, "limited", ${JSON.stringify(ansFile)}] } },
          { runtime: "acme/runtime/tracked/1", account: "acct-p2", cfg: { executable: ${JSON.stringify(process.execPath)}, args: [${JSON.stringify(fakeAcp)}, "done", ${JSON.stringify(ansFile)}], pricing: { m1: { input: 2, output: 10 } } } },
        ],
      },
    },
  },
} as never);
`,
        "utf8",
      );
      execFileSync(bin, ["check"], { cwd: teamDir, env, stdio: "pipe" });
      execFileSync(bin, ["host", "--once"], { cwd: teamDir, env, stdio: "pipe" });

      const endLog = join(env.XDG_STATE_HOME, "telar", "acme", "roots", "logs", "end.jsonl");
      const rows: readonly unknown[] = readFileSync(endLog, "utf8")
        .trim()
        .split("\n")
        .map((line): unknown => JSON.parse(line));
      expect(rows).toEqual(
        expect.arrayContaining([
          { account: "acct-unopened", session: null, seat: "s-000001" },
          { account: "acct-p1", session: "sess-p1", seat: "s-000001" },
          { account: "acct-p2", session: "sess-p2", seat: "s-000001" },
        ]),
      );
      expect(rows).toHaveLength(3);
      expect(existsSync(join(env.XDG_STATE_HOME, "telar", "acme", "seat-roots", "s-000001"))).toBe(
        false,
      );
    });
  });

  it("runs a worktree-backed builder role across multiple ACP turns with cost recorded in the trail", () => {
    const bin = telarBinary();
    withScratchDir("telar-ts-builder-acp-", (dir) => {
      const originBare = join(dir, "origin.git");
      const seedDir = join(dir, "seed");
      const teamDir = join(dir, "team");
      mkdirSync(seedDir, { recursive: true });
      mkdirSync(join(teamDir, "node_modules"), { recursive: true });
      symlinkSync(PACKAGE_ROOT, join(teamDir, "node_modules", "telar"));
      const gitEnv = {
        ...process.env,
        GIT_AUTHOR_NAME: "Test",
        GIT_AUTHOR_EMAIL: "test@example.com",
        GIT_COMMITTER_NAME: "Test",
        GIT_COMMITTER_EMAIL: "test@example.com",
      };
      execFileSync("git", ["init", "--bare", "--initial-branch=main", originBare], {
        env: gitEnv,
        stdio: "pipe",
      });
      execFileSync("git", ["init", "--initial-branch=main", seedDir], {
        env: gitEnv,
        stdio: "pipe",
      });
      writeFileSync(join(seedDir, "README.md"), "hello\n", "utf8");
      execFileSync("git", ["add", "README.md"], { cwd: seedDir, env: gitEnv, stdio: "pipe" });
      execFileSync("git", ["commit", "-m", "initial"], {
        cwd: seedDir,
        env: gitEnv,
        stdio: "pipe",
      });
      execFileSync("git", ["remote", "add", "origin", originBare], {
        cwd: seedDir,
        env: gitEnv,
        stdio: "pipe",
      });
      execFileSync("git", ["push", "-u", "origin", "main"], {
        cwd: seedDir,
        env: gitEnv,
        stdio: "pipe",
      });

      const env = {
        ...gitEnv,
        XDG_CONFIG_HOME: join(dir, "xdg-cfg"),
        XDG_DATA_HOME: join(dir, "xdg-data"),
        XDG_STATE_HOME: join(dir, "xdg-state"),
      };
      const fakeBuilderAcp = join(dir, "fake-builder-acp.mjs");
      const turnLog = join(dir, "builder-turns.jsonl");
      const counterFile = join(dir, "turn-counter.txt");
      const ansFile = join(dir, "builder-answer.json");
      writeFileSync(
        fakeBuilderAcp,
        `#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";
const [logFile, countFile, answerFile] = process.argv.slice(2);
const turn = existsSync(countFile) ? Number(readFileSync(countFile, "utf8").trim() || "0") : 0;
writeFileSync(countFile, String(turn + 1), "utf8");
const send = (obj) => process.stdout.write(JSON.stringify(obj) + "\\n");
for await (const raw of createInterface({ input: process.stdin })) {
  if (!raw.trim()) continue;
  const msg = JSON.parse(raw);
  if (msg.method === "initialize") {
    send({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: 1, agentCapabilities: { loadSession: true } } });
  } else if (msg.method === "session/new") {
    send({ jsonrpc: "2.0", id: msg.id, result: { sessionId: "sess-builder-1", models: { currentModelId: "model-b" } } });
  } else if (msg.method === "session/load") {
    send({ jsonrpc: "2.0", id: msg.id, result: { sessionId: msg.params.sessionId, models: { currentModelId: "model-b" } } });
  } else if (msg.method === "session/prompt") {
    const text = msg.params.prompt[0].text;
    const prevExisted = existsSync(join(process.cwd(), "step1.txt"));
    if (turn === 0) {
      writeFileSync(join(process.cwd(), "step1.txt"), "built-step-1\\n", "utf8");
      writeFileSync(answerFile, JSON.stringify({ note: "step1" }), "utf8");
    } else {
      writeFileSync(join(process.cwd(), "step2.txt"), "built-step-2\\n", "utf8");
      writeFileSync(answerFile, JSON.stringify({ note: "step2" }), "utf8");
    }
    execFileSync(process.env.TELAR_BIN, ["answer", "c-000001", answerFile], { stdio: "pipe" });
    appendFileSync(logFile, JSON.stringify({ turn, cwd: process.cwd(), prevExisted, hasPrefix: text.startsWith("Work directly in this seat worktree.\\n\\n"), method: turn === 0 ? "new" : "load" }) + "\\n");
    send({ jsonrpc: "2.0", id: msg.id, result: { stopReason: "end_turn", usage: { inputTokens: 1000, outputTokens: 500 } } });
  }
}
`,
        "utf8",
      );
      chmodSync(fakeBuilderAcp, 0o755);

      writeFileSync(
        join(teamDir, "installation.ts"),
        `import { answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
import { acpRuntime, gitWorkspace, GIT_WORKSPACE_GRANT, type AcpRuntimeCfg } from "telar/std";
const builder = role("builder", { view: "all" });
const ops = defineClass("ops", { authorized: [builder] });
const note = contract("note", { note: t.string({ nonEmpty: true }) });
const build = protocol("build", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["open", "mid", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("phase1", { from: "open", to: "mid", needs: [answer(builder, note)] }),
    step("phase2", { from: "mid", to: "done", needs: [answer(builder, note)] }),
  ],
});
type WtCfg = AcpRuntimeCfg & { readonly repoUrl: string };
const wtSchema: StandardSchema<WtCfg> = {
  "~standard": {
    version: 1,
    vendor: "acme",
    validate: (raw) => ({ value: raw as WtCfg }),
  },
};
const worktreeRuntime = defineRuntime({
  id: "acme/runtime/worktree/1",
  modes: ["turn"],
  cfg: wtSchema,
  start(input, powers) {
    const ws = gitWorkspace(powers, { repos: powers.roots["repos"] ?? "", workspaces: powers.roots["workspaces"] ?? "" });
    const prepared = ws.prepare({ seat: input.seat.seat, branch: \`seat/\${input.seat.seat}\`, repos: [{ id: "app", url: input.profile.cfg.repoUrl, base: "main" }] });
    return {
      transport: "acp",
      executable: input.profile.cfg.executable,
      args: input.profile.cfg.args,
      cwd: prepared.repos[0]?.dir,
      promptPrefix: "Work directly in this seat worktree.",
    };
  },
  outcome: (input) => acpRuntime.outcome({ ...input, profile: { runtime: acpRuntime.id, account: input.profile.account, cfg: input.profile.cfg } }),
  end(input, powers) {
    const ws = gitWorkspace(powers, { repos: powers.roots["repos"] ?? "", workspaces: powers.roots["workspaces"] ?? "" });
    ws.remove({ seat: input.seat.seat, repos: ["app"] });
  },
});
export const acme = defineInstallation({
  name: "acme",
  capabilities: ["process", "files"],
  runtimes: [worktreeRuntime],
  spec: () => installation({
    name: "acme",
    roles: [builder],
    classes: [ops],
    protocols: [build],
    root: build,
    roster: {
      seating: {},
      caps: {},
      bindings: { builder: { by: "case" } },
      grants: {
        acme: {
          process: [...GIT_WORKSPACE_GRANT],
          roots: [
            { root: "repos" },
            { root: "workspaces" },
          ],
          files: [
            { root: "workspaces", mode: "read-write" },
          ],
        },
      },
    },
  }),
});
export const { declare, call } = acme;
`,
        "utf8",
      );
      execFileSync(bin, ["init", "./installation.ts"], { cwd: teamDir, env, stdio: "pipe" });
      writeFileSync(
        join(teamDir, "telar.config.ts"),
        `import { acme } from "./installation.ts";
export default acme.config({
  name: "acme",
  initialCases: [{ kind: "open", protocol: "build", data: { title: "Multi-turn builder" } }],
  seating: {
    roles: {
      builder: {
        mode: "turn",
        profile: {
          runtime: "acme/runtime/worktree/1",
          account: "acct-builder",
          cfg: {
            executable: ${JSON.stringify(process.execPath)},
            args: [${JSON.stringify(fakeBuilderAcp)}, ${JSON.stringify(turnLog)}, ${JSON.stringify(counterFile)}, ${JSON.stringify(ansFile)}],
            repoUrl: ${JSON.stringify(originBare)},
            pricing: { "model-b": { input: 2, output: 10 } },
          },
        },
      },
    },
  },
} as never);
`,
        "utf8",
      );
      execFileSync(bin, ["check"], { cwd: teamDir, env, stdio: "pipe" });
      execFileSync(bin, ["host", "--once"], { cwd: teamDir, env, stdio: "pipe" });
      execFileSync(bin, ["host", "--once"], { cwd: teamDir, env, stdio: "pipe" });

      const turns: readonly unknown[] = readFileSync(turnLog, "utf8")
        .trim()
        .split("\n")
        .map((line): unknown => JSON.parse(line));
      expect(turns).toHaveLength(2);
      expect(turns[0]).toMatchObject({ hasPrefix: true, prevExisted: false });
      expect(turns[1]).toMatchObject({ hasPrefix: true, prevExisted: true });

      const caseDoc: unknown = JSON.parse(
        execFileSync(bin, ["case", "c-000001", "--json"], { cwd: teamDir, env, encoding: "utf8" }),
      );
      expect(caseDoc).toMatchObject({
        state: "done",
        cost: { known: true, turns: 2 },
      });
      const costObj: unknown =
        typeof caseDoc === "object" && caseDoc !== null ? Reflect.get(caseDoc, "cost") : undefined;
      const usd: unknown =
        typeof costObj === "object" && costObj !== null ? Reflect.get(costObj, "usd") : undefined;
      expect(typeof usd === "number" ? usd : Number.NaN).toBeCloseTo(0.014, 9);

      const worktreeDir = join(
        env.XDG_STATE_HOME,
        "telar",
        "acme",
        "roots",
        "workspaces",
        "s-000001",
      );
      const seatRootDir = join(env.XDG_STATE_HOME, "telar", "acme", "seat-roots", "s-000001");
      expect(existsSync(worktreeDir)).toBe(false);
      expect(existsSync(seatRootDir)).toBe(false);
      execFileSync(bin, ["replay"], { cwd: teamDir, env, stdio: "pipe" });
    });
  });

  it("resolves acpRuntime resumeCmd and prices transcript entries via since", () => {
    expect(acpRuntime.admitCfg({ executable: "x", resumeCmd: [] }).ok).toBe(false);
    expect(
      acpRuntime.admitCfg({ executable: "x", resumeCmd: ["cli", "--resume", "{session}"] }).ok,
    ).toBe(true);

    const profile: Profile<AcpRuntimeCfg> = {
      runtime: ACP_RUNTIME_ID,
      account: "acct-1",
      cfg: {
        executable: "x",
        env: { FOO: "bar" },
        resumeCmd: ["cli", "--resume", "{session}"],
        pricing: { "model-a": { input: 2, output: 10, cacheRead: 0.5 } },
      },
    };
    expect(acpRuntime.resumeCmd?.(profile, "sess-42", "/ws")).toEqual({
      executable: "cli",
      args: ["--resume", "sess-42"],
      env: { FOO: "bar" },
      cwd: "/ws",
    });

    const transcript = [
      JSON.stringify({
        timestamp: "2026-01-01T00:00:01.000Z",
        model: "model-a",
        usage: { input_tokens: 9999, output_tokens: 9999 },
      }),
      "not-json",
      JSON.stringify({
        timestamp: "2026-01-01T00:00:10.000Z",
        message: {
          model: "model-a",
          content: "attached answer",
          usage: { input_tokens: 1000, output_tokens: 200, cache_read_input_tokens: 400 },
        },
      }),
    ].join("\n");

    const since = acpRuntime.since?.(profile, "sess-42", "/ws", 1_767_225_605_000, transcript);
    expect(since?.text).toBe("attached answer");
    expect(since?.usage).toEqual({ input: 1000, output: 200, cacheRead: 400 });
    expect(since?.costUsd).toBeCloseTo(0.0042, 10);
  });
});

describe("SurfacePlugin SDK and terminalSurface", () => {
  it("validates surface ids, projects inbox, and builds inherited-tty attach spec", () => {
    expect(isValidSurfaceId(TERMINAL_SURFACE_ID)).toBe(true);
    expect(isValidSurfaceId("acme/surface/custom/1")).toBe(true);
    expect(isValidSurfaceId("acme/runtime/acp/1")).toBe(false);
    expect(terminalSurface.admitCfg({}).ok).toBe(true);
    expect(terminalSurface.admitCfg({ extra: 1 }).ok).toBe(false);

    const items = terminalSurface.inbox({
      cfg: {},
      status: {
        yourTurn: [
          { case: "c-000001", instance: "acme", state: "open", title: "Review", roles: ["lead"] },
        ],
        stuck: [
          { case: "c-000002", instance: "acme", state: "open", title: "Fix", role: "builder" },
        ],
        instances: [
          {
            name: "acme",
            heldSeats: [{ role: "reviewer", case: "c-000003", surface: TERMINAL_SURFACE_ID }],
          },
        ],
      },
    });
    expect(items).toHaveLength(3);
    expect(items[0]).toMatchObject({ kind: "yourTurn", case: "c-000001", roles: ["lead"] });
    expect(items[1]).toMatchObject({ kind: "stuck", case: "c-000002", roles: ["builder"] });
    expect(items[2]).toMatchObject({
      kind: "held",
      case: "c-000003",
      instance: "acme",
      roles: ["reviewer"],
      surface: TERMINAL_SURFACE_ID,
    });

    const spec = terminalSurface.attach({
      cfg: {},
      seat: {
        installation: "acme",
        seat: "s-000001",
        role: "reviewer",
        binding: { kind: "case", case_id: "c-000001" },
      },
      session: "sess-1",
      workspace: "/ws",
      resumeCmd: { executable: "cli", args: ["--resume", "sess-1"] },
    });
    expect(spec).toEqual({
      mode: "inherited-tty",
      command: { executable: "cli", args: ["--resume", "sess-1"], cwd: "/ws" },
    });
  });

  it("registers terminalSurface when an installation declares no surfaces", () => {
    const reviewer = role("reviewer", { view: "all" });
    const review = protocol("review", {
      data: fields({ title: t.string({ nonEmpty: true }) }),
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      steps: [
        step("finish", {
          from: "open",
          to: "done",
          needs: [answer(reviewer, contract("empty", {}))],
        }),
      ],
    });
    const inst = defineInstallation({
      name: "acme",
      runtimes: [acpRuntime],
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
    expect(inst.call({ type: "call", id: "1", point: "install:surfaces", args: {} })).toEqual({
      type: "answer",
      id: "1",
      value: [TERMINAL_SURFACE_ID],
    });
  });

  it("wires surfaces and runtime attach hooks through defineInstallation", () => {
    const reviewer = role("reviewer", { view: "all" });
    const ops = defineClass("ops", { authorized: [reviewer] });
    const empty = contract("empty", {});
    const review = protocol("review", {
      data: fields({ title: t.string({ nonEmpty: true }) }),
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      steps: [step("finish", { from: "open", to: "done", needs: [answer(reviewer, empty)] })],
    });
    const inst = defineInstallation({
      name: "acme",
      runtimes: [acpRuntime],
      surfaces: [terminalSurface],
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

    expect(inst.call({ type: "call", id: "1", point: "install:surfaces", args: {} })).toEqual({
      type: "answer",
      id: "1",
      value: [TERMINAL_SURFACE_ID],
    });
    expect(
      inst.call({
        type: "call",
        id: "2",
        point: "install:surface-admit",
        args: { surface: TERMINAL_SURFACE_ID, cfg: {} },
      }),
    ).toEqual({ type: "answer", id: "2", value: { ok: true } });

    const rc = inst.call({
      type: "call",
      id: "3",
      point: "runtime:resume-cmd",
      args: {
        runtime: ACP_RUNTIME_ID,
        profile: {
          runtime: ACP_RUNTIME_ID,
          account: "a1",
          cfg: { executable: "x", resumeCmd: ["cli", "{session}"] },
        },
        session: "sess-9",
        workspace: "/ws",
      },
    });
    expect(rc).toEqual({
      type: "answer",
      id: "3",
      value: { executable: "cli", args: ["sess-9"], env: undefined, cwd: "/ws" },
    });

    const att = inst.call({
      type: "call",
      id: "4",
      point: "surface:attach",
      args: {
        surface: TERMINAL_SURFACE_ID,
        cfg: {},
        seat: {
          installation: "acme",
          seat: "s-000001",
          role: "reviewer",
          binding: { kind: "case", case_id: "c-000001" },
        },
        session: "sess-9",
        workspace: "/ws",
        resumeCmd: { executable: "cli", args: ["sess-9"] },
      },
    });
    expect(att).toEqual({
      type: "answer",
      id: "4",
      value: {
        mode: "inherited-tty",
        command: { executable: "cli", args: ["sess-9"], env: undefined, cwd: "/ws" },
      },
    });

    const schema: StandardSchema<Record<string, never>> = {
      "~standard": { version: 1, vendor: "other", validate: () => ({ value: {} }) },
    };
    const foreign = defineSurface({
      id: "other/surface/bad/1",
      cfg: schema,
      inbox: () => [],
      attach: ({ resumeCmd }) => ({ mode: "inherited-tty", command: resumeCmd }),
    });
    expect(() =>
      defineInstallation({
        name: "acme",
        surfaces: [foreign],
        spec: () =>
          installation({
            name: "acme",
            roles: [reviewer],
            classes: [ops],
            protocols: [review],
            root: review,
            roster: { seating: {}, caps: {} },
          }),
      }),
    ).toThrow(SurfaceError);
  });
});

import { describe, expect, it } from "vitest";
import {
  answer,
  contract,
  defineClass,
  defineInstallation,
  defineRuntime,
  fields,
  installation,
  isValidRuntimeId,
  mergeSeating,
  protocol,
  role,
  RuntimeError,
  step,
  t,
  type Profile,
  type Seating,
  type StandardSchema,
  type WorldPowers,
} from "../src/spec.js";
import { ACP_RUNTIME_ID, acpRuntime, type AcpRuntimeCfg } from "../src/std.js";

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
    expect(inst.declare.fills).toContain("runtime:end");
    expect(inst.declare.fills).toContain("runtime:transcript-path");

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

    const endNoop = inst.call({
      type: "call",
      id: "6",
      point: "runtime:end",
      args: {
        runtime: ACP_RUNTIME_ID,
        seat: {
          installation: "acme",
          seat: "s-000001",
          role: "reviewer",
          binding: { kind: "case", case_id: "c-000001" },
        },
        profile: {
          runtime: ACP_RUNTIME_ID,
          account: "a1",
          cfg: { executable: "agy" },
        },
        session: "s-1",
        workspace: "/ws",
      },
    });
    expect(endNoop).toEqual({ type: "answer", id: "6", value: {} });

    const endObsoleteCfg = inst.call({
      type: "call",
      id: "7",
      point: "runtime:end",
      args: {
        runtime: ACP_RUNTIME_ID,
        seat: {
          installation: "acme",
          seat: "s-000001",
          role: "reviewer",
          binding: { kind: "case", case_id: "c-000001" },
        },
        profile: {
          runtime: ACP_RUNTIME_ID,
          account: "a1",
          cfg: { obsoleteLegacyKey: true },
        },
        session: "s-1",
        workspace: "/ws",
      },
    });
    expect(endObsoleteCfg).toEqual({ type: "answer", id: "7", value: {} });
    expect(
      acpRuntime.dispatch("runtime:end", {
        runtime: ACP_RUNTIME_ID,
        profile: { runtime: ACP_RUNTIME_ID, account: "a1", cfg: { obsoleteLegacyKey: 1 } },
      }),
    ).toEqual({});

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

  it("passes WorldPowers to start and optional end, and preserves promptPrefix", () => {
    const events: string[] = [];
    const seenPowers: WorldPowers[] = [];
    const custom = defineRuntime({
      id: "acme/runtime/worktree/1",
      modes: ["turn"],
      cfg: acpRuntime.cfg,
      start(input, powers) {
        seenPowers.push(powers);
        events.push(`start:${input.seat.seat}:${input.workspace}`);
        return {
          ...acpRuntime.start(
            { ...input, profile: { ...input.profile, runtime: ACP_RUNTIME_ID } },
            powers,
          ),
          cwd: `${input.workspace}/repo`,
          promptPrefix: `Work inside ${input.workspace}/repo.`,
        };
      },
      outcome: (input) =>
        acpRuntime.outcome({ ...input, profile: { ...input.profile, runtime: ACP_RUNTIME_ID } }),
      end(input, powers) {
        seenPowers.push(powers);
        events.push(`end:${input.seat.seat}:${input.session ?? "none"}:${input.workspace}`);
      },
    });

    const fakePowers: WorldPowers = {
      roots: { workspaces: "/state/roots/workspaces" },
      process: () => {
        throw new Error("unused");
      },
      files: {
        read: () => "",
        write: () => {},
        remove: () => false,
        removeDir: () => false,
        checkWritable: () => {},
      },
      network: () => {
        throw new Error("unused");
      },
      read: {
        case: () => undefined,
        lineage: () => [],
        seats: () => [],
        query: () => [],
        rules: () => ({}),
        instanceCase: () => ({ exists: false }),
      },
    };
    const seat = {
      installation: "acme",
      seat: "s-000001",
      role: "worker",
      binding: { kind: "case" as const, case_id: "c-000001" },
    };
    const profile = {
      runtime: "acme/runtime/worktree/1",
      account: "acct-1",
      cfg: { executable: "fake-acp" },
    };

    const spec = custom.dispatch(
      "runtime:start",
      {
        runtime: "acme/runtime/worktree/1",
        session: "new",
        profile,
        workspace: "/state/seat-roots/s-000001/work",
        prompt: "do the work",
        seat,
      },
      fakePowers,
    );
    expect(spec).toEqual({
      transport: "acp",
      executable: "fake-acp",
      args: undefined,
      env: undefined,
      cwd: "/state/seat-roots/s-000001/work/repo",
      promptPrefix: "Work inside /state/seat-roots/s-000001/work/repo.",
    });

    const ended = custom.dispatch(
      "runtime:end",
      {
        runtime: "acme/runtime/worktree/1",
        seat,
        profile,
        session: "sess-1",
        workspace: "/state/seat-roots/s-000001/work",
      },
      fakePowers,
    );
    expect(ended).toEqual({});

    const endedNoSession = custom.dispatch(
      "runtime:end",
      {
        runtime: "acme/runtime/worktree/1",
        seat,
        profile,
        session: "",
        workspace: "/state/seat-roots/s-000001/work",
      },
      fakePowers,
    );
    expect(endedNoSession).toEqual({});

    expect(seenPowers).toEqual([fakePowers, fakePowers, fakePowers]);
    expect(events).toEqual([
      "start:s-000001:/state/seat-roots/s-000001/work",
      "end:s-000001:sess-1:/state/seat-roots/s-000001/work",
      "end:s-000001:none:/state/seat-roots/s-000001/work",
    ]);
  });
});

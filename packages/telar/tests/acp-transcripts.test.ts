import { describe, expect, it } from "vitest";
import { RuntimeError, type Profile } from "../src/spec.js";
import { ACP_RUNTIME_ID, acpRuntime, type AcpRuntimeCfg } from "../src/std.js";

const CLAUDE = "/acct/claude";
const CODEX = "/acct/codex";
const TREE = "/work/trees/c-1";
const RATES = { input: 2, output: 10, cacheRead: 0.5, cacheWrite: 4, cacheWrite1h: 8 };
const claudeCfg: AcpRuntimeCfg = {
  executable: "claude-acp",
  env: { CLAUDE_CONFIG_DIR: CLAUDE },
  transcriptLayout: "claude-project",
  pricing: { "model-a": RATES },
};
const codexCfg: AcpRuntimeCfg = {
  executable: "codex-acp",
  env: { CODEX_HOME: CODEX },
  transcriptLayout: "codex-rollout",
  model: "model-a",
  pricing: { "model-a": RATES },
};
const profile = (cfg: AcpRuntimeCfg): Profile<AcpRuntimeCfg> => ({
  runtime: ACP_RUNTIME_ID,
  account: "acct",
  cfg,
});
const AFTER = Date.UTC(2026, 11, 13, 10, 0, 0);
const OLD = "2026-01-02T03:04:05.000Z";
const IN = "2026-12-13T10:00:01.000Z";
const LATE = "2026-12-13T11:00:00.000Z";
const ctx = (priorLines: number) => ({ cwd: TREE, throughMs: AFTER + 60_000, priorLines });
const jsonl = (rows: readonly object[]) => rows.map((r) => `${JSON.stringify(r)}\n`).join("");

const since = (cfg: AcpRuntimeCfg, session: string, prior: object[], fresh: object[]) =>
  acpRuntime.since?.(
    profile(cfg),
    session,
    "/ws",
    AFTER,
    jsonl([...prior, ...fresh]),
    ctx(prior.length),
  );

const assistant = (id: string, at: string, usage: object, extra: object = {}) => ({
  type: "assistant",
  sessionId: "sess-1",
  cwd: TREE,
  timestamp: at,
  uuid: `u-${id}-${JSON.stringify(usage).length}`,
  message: { id, model: "model-a", usage },
  ...extra,
});
const claude = (prior: object[], fresh: object[]) => since(claudeCfg, "sess-1", prior, fresh);

const SID = "0199a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
type Four = readonly [number, number, number, number];
const usage = ([
  input_tokens,
  cached_input_tokens,
  output_tokens,
  reasoning_output_tokens,
]: Four) => ({
  input_tokens,
  cached_input_tokens,
  output_tokens,
  reasoning_output_tokens,
});
const count = (at: string, total: Four, last?: Four) => ({
  timestamp: at,
  type: "event_msg",
  payload: {
    type: "token_count",
    info: { total_token_usage: usage(total), ...(last ? { last_token_usage: usage(last) } : {}) },
  },
});
const meta = (id = SID, cwd = TREE) => ({
  timestamp: OLD,
  type: "session_meta",
  payload: { id, cwd },
});
const turn = (at: string, model = "model-a", cwd = TREE) => ({
  timestamp: at,
  type: "turn_context",
  payload: { cwd, model },
});
const BASE: Four = [1000, 200, 100, 20];
const HISTORY = [meta(), turn(OLD), count(OLD, BASE, BASE)];
const codex = (fresh: object[], prior: object[] = HISTORY) => since(codexCfg, SID, prior, fresh);

const admit = (cfg: object) => acpRuntime.admitCfg({ executable: "x", ...cfg });
const path = (cfg: AcpRuntimeCfg, session: string, cwd?: string) =>
  acpRuntime.transcriptPath?.(profile(cfg), session, "/ws", cwd ? { cwd } : undefined);
const pathCall = (cfg: AcpRuntimeCfg, context?: unknown) =>
  acpRuntime.dispatch("runtime:transcript-path", {
    profile: profile(cfg),
    session: "sess-1",
    workspace: "/ws",
    context,
  });
const sinceCall = (context: unknown) =>
  acpRuntime.dispatch("runtime:since", {
    profile: profile(claudeCfg),
    session: "sess-1",
    workspace: "/ws",
    afterMs: AFTER,
    transcript: "",
    context,
  });
const u = (input_tokens: number, output_tokens: number, more: object = {}) => ({
  input_tokens,
  output_tokens,
  ...more,
});

describe("acpRuntime transcriptLayout admission", () => {
  it("needs the layout's absolute account root and refuses a fixed transcriptDir beside it", () => {
    expect(
      admit({ transcriptLayout: "claude-project", env: { CLAUDE_CONFIG_DIR: CLAUDE } }).ok,
    ).toBe(true);
    expect(admit({ transcriptLayout: "codex-rollout", env: { CODEX_HOME: CODEX } }).ok).toBe(true);
    expect(admit({ transcriptLayout: "claude-project" })).toMatchObject({
      ok: false,
      issues: [{ path: ["env", "CLAUDE_CONFIG_DIR"] }],
    });
    expect(admit({ transcriptLayout: "codex-rollout", env: { CODEX_HOME: "rel/codex" } }).ok).toBe(
      false,
    );
    expect(admit({ transcriptLayout: "claude-project", env: { CODEX_HOME: CODEX } }).ok).toBe(
      false,
    );
    const both = {
      transcriptLayout: "codex-rollout",
      transcriptDir: "/t",
      env: { CODEX_HOME: CODEX },
    };
    expect(admit(both)).toMatchObject({ ok: false, issues: [{ path: ["transcriptLayout"] }] });
    expect(admit({ transcriptLayout: "newest-file", env: {} }).ok).toBe(false);
  });
});

describe("acpRuntime transcript selectors", () => {
  it("selects the Claude project file of the resumed cwd under the profile's config dir", () => {
    expect(path(claudeCfg, "sess-1", "/work/trees/c-1")).toEqual({
      kind: "exact",
      root: CLAUDE,
      rootEnv: "CLAUDE_CONFIG_DIR",
      relative: "projects/-work-trees-c-1/sess-1.jsonl",
    });
  });

  it("truncates a long Claude project directory with the SDK's base-36 hash", () => {
    const cwd = `/work/${"deep-dir/".repeat(30)}tree`;
    const dir = `${cwd.replace(/[^a-zA-Z0-9]/g, "-").slice(0, 200)}-cpi7sd`;
    expect(path(claudeCfg, "s", cwd)).toMatchObject({ relative: `projects/${dir}/s.jsonl` });
  });

  it("selects a dated Codex rollout by exact session id", () => {
    expect(path(codexCfg, SID, TREE)).toEqual({
      kind: "dated",
      root: CODEX,
      rootEnv: "CODEX_HOME",
      dir: "sessions",
      prefix: "rollout-",
      suffix: `-${SID}.jsonl`,
    });
  });

  it("selects nothing without a cwd or for an unsafe session, and keeps transcriptDir literal", () => {
    expect(path(claudeCfg, "sess-1")).toBeUndefined();
    expect(path(codexCfg, "../etc", TREE)).toBeUndefined();
    expect(path(codexCfg, "a/b", TREE)).toBeUndefined();
    const fixed = { executable: "x", transcriptDir: "/t/" };
    expect(path(fixed, "sess-1", TREE)).toBe("/t/sess-1.jsonl");
  });

  it("dispatches a selector as { selector } and a fixed path as { path }", () => {
    expect(pathCall(claudeCfg, { cwd: TREE })).toMatchObject({ selector: { kind: "exact" } });
    expect(pathCall(claudeCfg)).toEqual({ path: null });
    expect(pathCall({ executable: "x", transcriptDir: "/t" }, { cwd: TREE })).toEqual({
      path: "/t/sess-1.jsonl",
    });
    expect(() => pathCall(claudeCfg, { cwd: "relative" })).toThrow(RuntimeError);
  });

  it("refuses a malformed since context and keeps the five-argument call", () => {
    expect(() => sinceCall({ cwd: TREE, throughMs: AFTER - 1, priorLines: 0 })).toThrow(
      RuntimeError,
    );
    expect(() => sinceCall({ cwd: TREE, throughMs: AFTER, priorLines: -1 })).toThrow(RuntimeError);
    expect(() => sinceCall({ cwd: TREE, throughMs: AFTER, priorLines: 0.5 })).toThrow(RuntimeError);
    expect(sinceCall(null)).toBeNull();
    expect(acpRuntime.since?.(profile(claudeCfg), "sess-1", "/ws", AFTER, "{}\n")).toBeUndefined();
  });
});

describe("acpRuntime Claude interval pricing", () => {
  it("counts each new message once at its final streamed usage and skips historical ids", () => {
    const prior = [assistant("m-old", OLD, u(9000, 900))];
    const fresh = [
      assistant("m-new", IN, u(2000, 1, { cache_read_input_tokens: 1000 })),
      assistant("m-new", IN, u(2000, 300, { cache_read_input_tokens: 1000 })),
      assistant("m-old", IN, u(9000, 900)),
      assistant("m-late", LATE, u(5000, 500)),
      {
        type: "user",
        sessionId: "sess-1",
        timestamp: IN,
        uuid: "u-user",
        message: { role: "user" },
      },
    ];
    const r = claude(prior, fresh);
    expect(r?.usage).toEqual({ input: 2000, output: 300, cacheRead: 1000 });
    expect(r?.costUsd).toBeCloseTo((2000 * 2 + 300 * 10 + 1000 * 0.5) / 1e6, 12);
  });

  it("prices 1-hour cache writes and keeps tokens without USD for a model with no rate", () => {
    const ttl = { ephemeral_5m_input_tokens: 100, ephemeral_1h_input_tokens: 200 };
    const w = u(10, 10, { cache_creation_input_tokens: 300, cache_creation: ttl });
    const r = claude([], [assistant("m-1", IN, w)]);
    expect(r?.usage).toMatchObject({ cacheWrite: 300, cacheWrite1h: 200 });
    expect(r?.costUsd).toBeCloseTo((10 * 2 + 10 * 10 + 100 * 4 + 200 * 8) / 1e6, 12);
    const other = assistant("m-2", IN, u(10, 10));
    const mixed = claude(
      [],
      [
        assistant("m-1", IN, u(10, 10)),
        { ...other, message: { ...other.message, model: "model-z" } },
      ],
    );
    expect(mixed).toEqual({ usage: { input: 20, output: 20 }, costUsd: undefined });
  });

  it("prices nothing on a conflicting session or cwd, malformed counts or a malformed line", () => {
    const ok = assistant("m-1", IN, u(10, 10));
    expect(claude([], [ok, { ...ok, sessionId: "sess-2", uuid: "x" }])).toBeUndefined();
    expect(claude([], [ok, { ...ok, cwd: "/elsewhere", uuid: "y" }])).toBeUndefined();
    expect(claude([], [assistant("m-1", IN, u(-1, 10))])).toBeUndefined();
    expect(claude([], [assistant("m-1", IN, u(1.5, 10))])).toBeUndefined();
    const raw = `${jsonl([ok])}{"type":`;
    expect(
      acpRuntime.since?.(profile(claudeCfg), "sess-1", "/ws", AFTER, raw, ctx(0)),
    ).toBeUndefined();
    expect(claude([{ broken: true }], [])).toBeUndefined();
  });

  it("prices nothing without the interval context or without new usage", () => {
    const tr = jsonl([assistant("m-1", IN, u(10, 10))]);
    expect(acpRuntime.since?.(profile(claudeCfg), "sess-1", "/ws", AFTER, tr)).toBeUndefined();
    expect(claude([assistant("m-1", OLD, u(10, 10))], [])).toBeUndefined();
  });
});

describe("acpRuntime Codex interval pricing", () => {
  it("counts genuine equal advances twice and a repeated snapshot never", () => {
    const step: Four = [600, 100, 80, 10];
    const r = codex([
      turn(IN),
      { timestamp: IN, type: "event_msg", payload: { type: "token_count", info: null } },
      count(IN, [1600, 300, 180, 30], step),
      count(IN, [1600, 300, 180, 30], step),
      count(IN, [2200, 400, 260, 40], step),
    ]);
    expect(r?.usage).toEqual({ input: 1000, output: 160, cacheRead: 200, thought: 20 });
    expect(r?.costUsd).toBeCloseTo((1000 * 2 + 160 * 10 + 200 * 0.5) / 1e6, 12);
  });

  it("prices nothing on a reset, a disagreeing last usage, a moved cwd or a foreign session", () => {
    expect(codex([count(IN, [10, 0, 1, 0])])).toBeUndefined();
    expect(codex([count(IN, [1600, 300, 180, 30], [1, 0, 1, 0])])).toBeUndefined();
    expect(
      codex([turn(IN, "model-a", "/elsewhere"), count(IN, [1600, 300, 180, 30])]),
    ).toBeUndefined();
    expect(
      codex([count(IN, [1600, 300, 180, 30])], [meta("other"), count(OLD, BASE)]),
    ).toBeUndefined();
    expect(codex([count(IN, [1600, 300, 180, 30])], [meta(SID, "/elsewhere")])).toBeUndefined();
    expect(codex([count(IN, [1600, 300, 180, 30])], [])).toBeUndefined();
    expect(
      codex([count(IN, [1600, 300, 100, 30])], [meta(), count(OLD, [1600, 400, 100, 30])]),
    ).toBeUndefined();
  });

  it("without a baseline counts only a verified zero origin or a fresh turn's last usage", () => {
    const fresh = [meta()];
    expect(codex([count(IN, [500, 0, 50, 0], [500, 0, 50, 0])], fresh)?.usage).toMatchObject({
      input: 500,
    });
    expect(codex([count(IN, [900, 0, 90, 0], [500, 0, 50, 0])], fresh)).toBeUndefined();
    const r = codex([turn(IN), count(IN, [900, 0, 90, 0], [500, 0, 50, 0])], fresh);
    expect(r?.usage).toMatchObject({ input: 500, output: 50 });
    expect(codex([count(IN, [900, 0, 90, 0])], fresh)).toBeUndefined();
  });

  it("attributes advances to each turn's model and leaves USD unknown when one has no rate", () => {
    const r = codex([
      turn(IN, "model-a"),
      count(IN, [1100, 200, 110, 20]),
      turn(IN, "model-z"),
      count(IN, [1300, 200, 130, 20]),
    ]);
    expect(r).toEqual({ usage: { input: 300, output: 30 }, costUsd: undefined });
  });

  it("moves the baseline past an out-of-window row without charging it", () => {
    const r = codex([count(LATE, [5000, 200, 500, 20]), count(IN, [5100, 200, 510, 20])]);
    expect(r?.usage).toMatchObject({ input: 100, output: 10 });
  });
});

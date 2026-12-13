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
const jsonl = (rows: readonly (object | string)[]) =>
  rows.map((r) => `${typeof r === "string" ? r : JSON.stringify(r)}\n`).join("");

const since = (
  cfg: AcpRuntimeCfg,
  session: string,
  prior: (object | string)[],
  fresh: (object | string)[],
) =>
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
const claude = (prior: (object | string)[], fresh: (object | string)[]) =>
  since(claudeCfg, "sess-1", prior, fresh);

const SID = "0199a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";
type Four = readonly [number, number, number, number, number?];
const usage = ([input, cached, output, reasoning, writes = 0]: Four) => ({
  input_tokens: input,
  cached_input_tokens: cached,
  cache_write_input_tokens: writes,
  output_tokens: output,
  reasoning_output_tokens: reasoning,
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
const codex = (fresh: (object | string)[], prior: (object | string)[] = HISTORY) =>
  since(codexCfg, SID, prior, fresh);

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

const NO_CACHE_RATES = { input: 2, output: 10 };
const priced = (cfg: AcpRuntimeCfg, pricing: AcpRuntimeCfg["pricing"]) => ({ ...cfg, pricing });

describe("acpRuntime interval pricing withholds USD unless every counted row is proven", () => {
  it("keeps every token and withholds USD when one Claude message names no model", () => {
    const named = assistant("m-1", IN, u(100, 1));
    const bare = { ...assistant("m-2", IN, u(100, 1)), message: { id: "m-2", usage: u(100, 1) } };
    expect(claude([], [named, bare])).toEqual({
      usage: { input: 200, output: 2 },
      costUsd: undefined,
    });
  });

  it("withholds USD for cache tokens without a rate and prices an explicit zero rate", () => {
    const row = assistant("m-1", IN, u(100, 1, { cache_read_input_tokens: 1000 }));
    const unrated = priced(claudeCfg, { "model-a": NO_CACHE_RATES });
    expect(since(unrated, "sess-1", [], [row])).toEqual({
      usage: { input: 100, output: 1, cacheRead: 1000 },
      costUsd: undefined,
    });
    const zero = priced(claudeCfg, { "model-a": { ...NO_CACHE_RATES, cacheRead: 0 } });
    expect(since(zero, "sess-1", [], [row])?.costUsd).toBeCloseTo(210 / 1e6, 12);
  });

  it("counts only assistant rows with numeric counters and reads nothing beside a mixed-model id", () => {
    const user = { ...assistant("m-u", IN, u(100, 1)), type: "user" };
    expect(claude([], [user])).toBeUndefined();
    expect(claude([], [assistant("m-1", IN, {})])).toBeUndefined();
    expect(claude([], [assistant("m-1", IN, { input_tokens: 5 })])).toBeUndefined();
    const a = assistant("m-1", IN, u(100, 1));
    const b = { ...a, uuid: "u-b", message: { ...a.message, model: "model-b" } };
    const valid = assistant("m-2", IN, u(50, 5));
    expect(claude([], [valid, a, b])).toBeUndefined();
    const streamed = { ...a, uuid: "u-c", message: { ...a.message, usage: u(100, 9) } };
    expect(claude([], [a, streamed])?.costUsd).toBeCloseTo(290 / 1e6, 12);
  });

  it("resets the model at each turn_context to its own or cfg.model, else leaves USD unknown", () => {
    const bare = { timestamp: IN, type: "turn_context", payload: { cwd: TREE } };
    const step = count(IN, [1100, 200, 110, 20]);
    const both = { "model-a": RATES, "model-b": { ...RATES, input: 8 } };
    const withB = { ...priced(codexCfg, both), model: "model-b" };
    expect(since(withB, SID, HISTORY, [bare, step])?.costUsd).toBeCloseTo(
      (100 * 8 + 10 * 10) / 1e6,
      12,
    );
    const noFallback = { ...codexCfg, model: undefined };
    expect(since(noFallback, SID, HISTORY, [bare, step])).toEqual({
      usage: { input: 100, output: 10 },
      costUsd: undefined,
    });
  });

  it("carries Codex cache writes through the baseline, snapshots and pricing", () => {
    const zero = [meta()];
    const first = count(IN, [100, 0, 1, 0, 25], [100, 0, 1, 0, 25]);
    const r = codex([first, first], zero);
    expect(r?.usage).toEqual({ input: 100, output: 1, cacheWrite: 25 });
    expect(r?.costUsd).toBeCloseTo((200 + 10 + 25 * 4) / 1e6, 12);
    const base: Four = [1000, 200, 100, 20, 300];
    const history = [meta(), turn(OLD), count(OLD, base, base)];
    const later = count(IN, [1100, 200, 110, 20, 340]);
    expect(codex([later, later], history)?.usage).toMatchObject({ input: 100, cacheWrite: 40 });
    const unrated = priced(codexCfg, { "model-a": NO_CACHE_RATES });
    expect(since(unrated, SID, zero, [first])?.costUsd).toBeUndefined();
  });
});

const VALID = assistant("v", IN, u(100, 1));
const usageLine = (body: unknown, extra: object = {}) => ({
  ...assistant("m", IN, {}),
  message: { id: "m", model: "model-a", usage: body },
  ...extra,
});
const unrated = (cfg: AcpRuntimeCfg) => priced(cfg, {});
const CLAUDE_MUTATIONS: readonly (readonly [string, object | string])[] = [
  ["another session", usageLine(u(5, 5), { sessionId: "sess-2" })],
  ["another cwd", usageLine(u(5, 5), { cwd: "/elsewhere" })],
  ["an unparsable line", '{"type":"assistant"'],
  [
    "usage without an id or uuid",
    { type: "assistant", timestamp: IN, message: { model: "model-a", usage: u(5, 5) } },
  ],
  ["usage that is a number", usageLine(15)],
  ["usage that is an array", usageLine([])],
  ["an empty usage", usageLine({})],
  ["a string counter", usageLine({ input_tokens: "5", output_tokens: 1 })],
  ["a negative counter", usageLine(u(-5, 1))],
  ["a fractional counter", usageLine(u(1.5, 1))],
  ["a missing output counter", usageLine({ input_tokens: 5 })],
  ["cache_creation that is not an object", usageLine(u(5, 1, { cache_creation: 3 }))],
  [
    "cache-write subsets above their stated total",
    usageLine(
      u(5, 1, {
        cache_creation_input_tokens: 10,
        cache_creation: { ephemeral_5m_input_tokens: 5, ephemeral_1h_input_tokens: 100 },
      }),
    ),
  ],
  [
    "thinking tokens above output",
    usageLine(u(5, 1, { output_tokens_details: { thinking_tokens: 2 } })),
  ],
  [
    "the same id naming another model without usage",
    { ...VALID, uuid: "u-b", message: { id: "v", model: "model-b" } },
  ],
  [
    "an assistant line without usage, id or uuid",
    { type: "assistant", timestamp: IN, message: { model: "model-a" } },
  ],
  ["a usage line without a timestamp", usageLine(u(5, 5), { timestamp: undefined })],
  ["a usage line with an unparsable timestamp", usageLine(u(5, 5), { timestamp: "yesterday" })],
  ["a user line from another session", { type: "user", sessionId: "sess-2", timestamp: IN }],
];

describe("acpRuntime Claude line invariants", () => {
  it("prices the valid row beside an out-of-window row and keeps tokens without a rate", () => {
    const clean = { usage: { input: 100, output: 1 }, costUsd: 210 / 1e6 };
    expect(claude([], [VALID])).toEqual(clean);
    expect(claude([], [VALID, assistant("late", LATE, u(5, 5))])).toEqual(clean);
    expect(since(unrated(claudeCfg), "sess-1", [], [VALID])).toEqual({
      usage: { input: 100, output: 1 },
      costUsd: undefined,
    });
  });

  it.each(CLAUDE_MUTATIONS)("reads nothing when %s precedes or follows a valid row", (_, line) => {
    expect(claude([], [VALID, line])).toBeUndefined();
    expect(claude([], [line, VALID])).toBeUndefined();
  });

  it("normalizes nested thinking tokens into thought, priced once inside output", () => {
    const row = assistant("t", IN, u(100, 80, { output_tokens_details: { thinking_tokens: 76 } }));
    const r = claude([], [row]);
    expect(r?.usage).toEqual({ input: 100, output: 80, thought: 76 });
    expect(r?.costUsd).toBeCloseTo((100 * 2 + 80 * 10) / 1e6, 12);
  });
});

const ADVANCE = [turn(IN), count(IN, [1100, 200, 110, 20], [100, 0, 10, 0])];
const snap = (info: unknown) => ({
  timestamp: IN,
  type: "event_msg",
  payload: { type: "token_count", info },
});
const CODEX_LINE_MUTATIONS: readonly (readonly [string, object | string])[] = [
  ["a turn_context in another cwd", turn(IN, "model-a", "/elsewhere")],
  [
    "a turn_context without cwd",
    { timestamp: IN, type: "turn_context", payload: { model: "model-a" } },
  ],
  ["an unparsable line", '{"type":"event_msg"'],
  ["info that is not an object", snap(5)],
  ["a missing counter", snap({ total_token_usage: { input_tokens: 1200, output_tokens: 120 } })],
  [
    "a non-numeric counter",
    snap({ total_token_usage: { ...usage([1200, 200, 120, 20]), output_tokens: "120" } }),
  ],
  ["a total with more cached than input", count(IN, [1100, 1200, 110, 20])],
  ["a snapshot without a timestamp", { ...count(IN, [1200, 200, 120, 20]), timestamp: undefined }],
];
const CODEX_SEQUENCE_MUTATIONS: readonly (readonly [string, object | string])[] = [
  ["a total that decreases", count(IN, [1000, 200, 100, 20])],
  ["a last usage that disagrees with its advance", count(IN, [1200, 200, 120, 20], [1, 0, 1, 0])],
  [
    "a repeated total whose last input exceeds it",
    count(IN, [1100, 200, 110, 20], [2000, 0, 0, 0]),
  ],
  [
    "a repeated total whose last claims cache writes",
    count(IN, [1100, 200, 110, 20], [100, 0, 0, 0, 100]),
  ],
  ["an advance with more cached than input", count(IN, [1101, 210, 110, 20])],
  ["an advance with more cache writes than input", count(IN, [1101, 200, 110, 20, 10])],
  ["an advance with more reasoning than output", count(IN, [1100, 200, 111, 70])],
];

describe("acpRuntime Codex line invariants", () => {
  it("prices the valid advance after an exact repeat and keeps tokens without a rate", () => {
    const clean = { usage: { input: 100, output: 10 }, costUsd: 300 / 1e6 };
    expect(codex(ADVANCE)).toEqual(clean);
    expect(codex([count(IN, BASE, BASE), ...ADVANCE])).toEqual(clean);
    expect(since(unrated(codexCfg), SID, HISTORY, ADVANCE)).toEqual({
      usage: { input: 100, output: 10 },
      costUsd: undefined,
    });
  });

  it.each(CODEX_LINE_MUTATIONS)("reads nothing when %s precedes or follows an advance", (_, l) => {
    expect(codex([...ADVANCE, l])).toBeUndefined();
    expect(codex([l, ...ADVANCE])).toBeUndefined();
  });

  it.each(CODEX_SEQUENCE_MUTATIONS)("reads nothing when %s follows an advance", (_, line) => {
    expect(codex([...ADVANCE, line])).toBeUndefined();
  });

  it("never lets a rejected snapshot reset the baseline", () => {
    const back = count(IN, BASE);
    const again = count(IN, [1100, 200, 110, 20]);
    expect(codex([...ADVANCE, back, again])).toBeUndefined();
    expect(codex([...ADVANCE, back])).toBeUndefined();
    const bad = [meta(), turn(OLD), count(OLD, [1000, 1200, 100, 20])];
    expect(codex(ADVANCE, bad)).toBeUndefined();
    expect(codex(ADVANCE, [...HISTORY, count(OLD, [1000, 1200, 100, 20])])).toBeUndefined();
  });

  it("reads nothing when a repeated total changes its last usage on either side of the boundary", () => {
    const changed = count(OLD, BASE, [500, 100, 50, 10]);
    expect(codex(ADVANCE, [...HISTORY, changed])).toBeUndefined();
    expect(codex([...ADVANCE, count(IN, [1100, 200, 110, 20], [50, 0, 5, 0])])).toBeUndefined();
    const unstated = [turn(IN), count(IN, [1100, 200, 110, 20])];
    expect(codex([...unstated, count(IN, [1100, 200, 110, 20], [50, 0, 5, 0])])).toBeUndefined();
    expect(codex([...unstated, count(IN, [1100, 200, 110, 20], [100, 0, 10, 0])])).toEqual({
      usage: { input: 100, output: 10 },
      costUsd: 300 / 1e6,
    });
  });

  it("refuses an impossible first step", () => {
    expect(codex([turn(IN), count(IN, [100, 90, 1, 0], [50, 0, 1, 0])], [meta()])).toBeUndefined();
    expect(codex([turn(IN), count(IN, [1, 0, 0, 0], [100, 0, 0, 0])], [meta()])).toBeUndefined();
  });

  it("reads nothing from a file whose session_meta does not name the session and cwd", () => {
    const noCwd = { timestamp: OLD, type: "session_meta", payload: { id: SID } };
    expect(codex(ADVANCE, [noCwd, turn(OLD), count(OLD, BASE, BASE)])).toBeUndefined();
    expect(codex(ADVANCE, [meta("other"), turn(OLD), count(OLD, BASE, BASE)])).toBeUndefined();
    expect(codex(ADVANCE, [meta(SID, "/elsewhere"), count(OLD, BASE, BASE)])).toBeUndefined();
    expect(codex(ADVANCE, [turn(OLD), count(OLD, BASE, BASE)])).toBeUndefined();
  });
});

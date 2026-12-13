import { describe, expect, it } from "vitest";
import { defineRuntime } from "../src/spec.js";
import { ACP_RUNTIME_ID, acpRuntime, type AcpModelPrice } from "../src/std.js";

const ROOT = "/scratch/claude-a";
const CWD = "/work/seat-1";
const SESSION = "sess-1";
const AFTER = Date.parse("2026-12-13T10:00:00.000Z");
const THROUGH = AFTER + 60_000;
const RATES: Readonly<Record<string, AcpModelPrice>> = {
  "model-a": { input: 2, output: 10, cacheRead: 0.5 },
};
const iso = (ms: number) => new Date(ms).toISOString();

type Row = Record<string, unknown> | string;
const cfg = (over: Record<string, unknown> = {}) => ({
  executable: "claude-acp",
  env: { CLAUDE_CONFIG_DIR: ROOT },
  transcriptLayout: "claude-project",
  resumeCmd: ["claude", "--resume", "{session}"],
  pricing: RATES,
  ...over,
});
const profile = (over: Record<string, unknown> = {}) => ({
  runtime: ACP_RUNTIME_ID,
  account: "acct-a",
  cfg: cfg(over),
});
const text = (rows: readonly Row[], eol = "\n") =>
  rows.map((r) => (typeof r === "string" ? r : JSON.stringify(r))).join(eol) + eol;
const since = (body: string, priorLines = 0, over: Record<string, unknown> = {}) =>
  acpRuntime.dispatch("runtime:since", {
    profile: profile(over),
    session: SESSION,
    workspace: "/host/ws",
    afterMs: AFTER,
    transcript: body,
    context: { cwd: CWD, throughMs: THROUGH, priorLines },
  });
const sinceRows = (rows: readonly Row[], priorLines = 0) => since(text(rows), priorLines);

interface Asst {
  readonly id?: unknown;
  readonly uuid?: unknown;
  readonly at?: unknown;
  readonly model?: unknown;
  readonly usage?: unknown;
}
const asst = (o: Asst) => {
  const at = Object.hasOwn(o, "at") ? o.at : AFTER + 1000;
  const model = Object.hasOwn(o, "model") ? o.model : "model-a";
  return {
    type: "assistant",
    sessionId: SESSION,
    cwd: CWD,
    ...(o.uuid === undefined ? {} : { uuid: o.uuid }),
    ...(at === undefined ? {} : { timestamp: typeof at === "number" ? iso(at) : at }),
    message: {
      ...(o.id === undefined ? {} : { id: o.id }),
      ...(model === undefined ? {} : { model }),
      ...(o.usage === undefined ? {} : { usage: o.usage }),
    },
  };
};
const USAGE = { input_tokens: 2000, output_tokens: 300, cache_read_input_tokens: 1000 };
const CLEAN = asst({ id: "msg-new", uuid: "u-new", usage: USAGE });
const OLD = asst({ id: "msg-old", uuid: "u-old", at: AFTER - 5000, usage: USAGE });
const USER = { type: "user", sessionId: SESSION, cwd: CWD, uuid: "u-user", timestamp: iso(AFTER) };
const PRICED = { usage: { input: 2000, output: 300, cacheRead: 1000 }, costUsd: 0.0075 };

const TTL = { ephemeral_5m_input_tokens: 4, ephemeral_1h_input_tokens: 6 };
const DETAILS = { thinking_tokens: 5 };
const block = (output_tokens: number) =>
  asst({ id: "msg-new", uuid: `u-${output_tokens}`, usage: { ...USAGE, output_tokens } });
const fifty = (output_tokens: number) => ({ input_tokens: 50, output_tokens });
const stamped = (id: string, ms: number) => asst({ id, at: ms, usage: { ...USAGE } });
const badUsage = (key: string, value: unknown) => {
  const usage = {
    ...USAGE,
    cache_creation_input_tokens: 10,
    cache_creation: TTL,
    output_tokens_details: DETAILS,
    [key]: value,
  };
  return [asst({ id: "msg-bad", usage })];
};
const SYNTHETIC = "<synthetic>";
const NATIVE_ZERO = {
  input_tokens: 0,
  output_tokens: 0,
  cache_creation_input_tokens: 0,
  cache_read_input_tokens: 0,
  output_tokens_details: null,
  cache_creation: { ephemeral_1h_input_tokens: 0, ephemeral_5m_input_tokens: 0 },
  fallback_credit: null,
  iterations: null,
  speed: null,
  service_tier: null,
};
const syn = (id: string, usage?: unknown, over: Asst = {}) =>
  asst({ id, uuid: `u-${id}`, model: SYNTHETIC, usage, ...over });

const MUTATIONS: Readonly<Record<string, readonly Row[]>> = {
  "empty id with usage": [asst({ id: "", usage: USAGE })],
  "whitespace id with usage": [asst({ id: "  ", uuid: " ", usage: USAGE })],
  "empty id without usage": [asst({ id: "" })],
  "whitespace id without usage": [asst({ id: " \t", uuid: "" })],
  "no id and no uuid": [asst({ usage: USAGE })],
  "non-string id": [asst({ id: 7, uuid: "u-7", usage: USAGE })],
  "conflicting sessionId": [{ ...USER, sessionId: "sess-other" }],
  "conflicting cwd": [{ ...USER, cwd: "/work/seat-2" }],
  "null sessionId": [{ ...USER, sessionId: null }],
  "conflicting models": [
    asst({ id: "msg-m", model: "model-a", usage: USAGE }),
    asst({ id: "msg-m", model: "model-b", usage: USAGE }),
  ],
  "conflicting models through a uuid": [
    asst({ id: "msg-m", uuid: "u-m", model: "model-a" }),
    asst({ uuid: "u-m", model: "model-b", usage: USAGE }),
  ],
  "blank model": [asst({ id: "msg-b", model: " ", usage: USAGE })],
  "unplaceable timestamp": [asst({ id: "msg-t", at: "yesterday", usage: USAGE })],
  "offset timestamp": [asst({ id: "msg-t", at: "2026-12-13T11:00:00+01:00", usage: USAGE })],
  "missing timestamp": [asst({ id: "msg-t", at: undefined, usage: USAGE })],
  "assistant without a message": [{ type: "assistant", uuid: "u-x", timestamp: iso(AFTER) }],
  "blank line": [""],
  "whitespace line": ["   "],
  "malformed JSON": ['{"type":"assistant"'],
  "non-object line": ["[1,2]"],
  "null usage": [asst({ id: "msg-n", usage: null })],
  "null input_tokens": badUsage("input_tokens", null),
  "null output_tokens": badUsage("output_tokens", null),
  "null cache_read_input_tokens": badUsage("cache_read_input_tokens", null),
  "null cache_creation_input_tokens": badUsage("cache_creation_input_tokens", null),
  "array cache_creation": badUsage("cache_creation", []),
  "scalar cache_creation": badUsage("cache_creation", 0),
  "null ephemeral_5m_input_tokens": badUsage("cache_creation", {
    ...TTL,
    ephemeral_5m_input_tokens: null,
  }),
  "null ephemeral_1h_input_tokens": badUsage("cache_creation", {
    ...TTL,
    ephemeral_1h_input_tokens: null,
  }),
  "array output_tokens_details": badUsage("output_tokens_details", []),
  "string output_tokens_details": badUsage("output_tokens_details", "none"),
  "null thinking_tokens": badUsage("output_tokens_details", { thinking_tokens: null }),
  "synthetic input": [syn("msg-s", { ...NATIVE_ZERO, input_tokens: 42 })],
  "synthetic output": [syn("msg-s", { input_tokens: 0, output_tokens: 3 })],
  "synthetic cache read only": [syn("msg-s", { ...NATIVE_ZERO, cache_read_input_tokens: 9 })],
  "synthetic cache write only": [
    syn("msg-s", { ...NATIVE_ZERO, cache_creation_input_tokens: 9, cache_creation: null }),
  ],
  "synthetic 1h write only": [
    syn("msg-s", {
      ...NATIVE_ZERO,
      cache_creation_input_tokens: 9,
      cache_creation: { ephemeral_5m_input_tokens: 0, ephemeral_1h_input_tokens: 9 },
    }),
  ],
  "synthetic without usage": [syn("msg-s")],
  "synthetic with a null counter": [syn("msg-s", { ...NATIVE_ZERO, input_tokens: null })],
  "synthetic nonzero beside a later zero": [
    syn("msg-s", { ...NATIVE_ZERO, input_tokens: 5 }),
    syn("msg-s", NATIVE_ZERO, { uuid: "u-msg-s2" }),
  ],
  "nonzero under a model-less alias of a synthetic": [
    syn("msg-s", NATIVE_ZERO),
    asst({ uuid: "u-msg-s", model: undefined, usage: { input_tokens: 7, output_tokens: 0 } }),
  ],
  "nonzero model-less alias before its synthetic": [
    asst({ uuid: "u-msg-s", model: undefined, usage: { input_tokens: 7, output_tokens: 0 } }),
    syn("msg-s", NATIVE_ZERO),
  ],
  "synthetic and a priced model on one message": [
    syn("msg-s", NATIVE_ZERO),
    asst({ id: "msg-s", model: "model-a", usage: USAGE }),
  ],
  "fractional counter": [asst({ id: "msg-f", usage: { ...USAGE, input_tokens: 1.5 } })],
  "negative counter": [asst({ id: "msg-f", usage: { ...USAGE, output_tokens: -1 } })],
  "unsafe counter": [asst({ id: "msg-f", usage: { ...USAGE, input_tokens: 2 ** 53 } })],
  "string counter": [asst({ id: "msg-f", usage: { ...USAGE, input_tokens: "5" } })],
  "TTL writes above stated writes": [
    asst({
      id: "msg-w",
      usage: {
        ...USAGE,
        cache_creation_input_tokens: 10,
        cache_creation: { ephemeral_5m_input_tokens: 8, ephemeral_1h_input_tokens: 8 },
      },
    }),
  ],
  "thinking above output": [
    asst({ id: "msg-th", usage: { ...USAGE, output_tokens_details: { thinking_tokens: 301 } } }),
  ],
  "one uuid on two message ids": [
    asst({ id: "msg-p1", uuid: "u-shared", usage: USAGE }),
    asst({ id: "msg-p2", uuid: "u-shared", usage: USAGE }),
  ],
};

describe("acpRuntime claude-project since: invalid records give no readings", () => {
  for (const [name, bad] of Object.entries(MUTATIONS)) {
    it(`${name}: before, after and in history`, () => {
      expect(sinceRows([USER, ...bad, CLEAN])).toBeNull();
      expect(sinceRows([USER, CLEAN, ...bad])).toBeNull();
      expect(sinceRows([...bad, CLEAN], bad.length)).toBeNull();
      expect(sinceRows([USER, CLEAN])).toEqual(PRICED);
      expect(sinceRows([OLD, CLEAN], 1)).toEqual(PRICED);
    });
  }

  it("a corrupt prefix line invalidates later clean usage", () => {
    expect(since(`{"type":"user"\n${text([CLEAN])}`, 1)).toBeNull();
    expect(since(`${text([OLD])}${text([CLEAN])}`, 1)).toEqual(PRICED);
  });

  it("an out-of-window or usage-free invalid record still invalidates", () => {
    const late = asst({ id: "msg-late", at: THROUGH + 1, usage: { ...USAGE, input_tokens: -1 } });
    const early = asst({ id: "", at: AFTER - 1 });
    expect(sinceRows([CLEAN, late])).toBeNull();
    expect(sinceRows([early, CLEAN])).toBeNull();
  });
});

const withRate = { pricing: { ...RATES, [SYNTHETIC]: { input: 1, output: 1, cacheRead: 1 } } };
const OMITTED_ZERO = { input_tokens: 0, output_tokens: 0 };
const POPULATED_ZERO = {
  ...OMITTED_ZERO,
  cache_read_input_tokens: 0,
  cache_creation_input_tokens: 0,
  cache_creation: { ephemeral_5m_input_tokens: 0, ephemeral_1h_input_tokens: 0 },
  output_tokens_details: { thinking_tokens: 0 },
};
const ZEROES: Readonly<Record<string, unknown>> = {
  native: NATIVE_ZERO,
  "null cache_creation": { ...POPULATED_ZERO, cache_creation: null },
  "null output_tokens_details": { ...POPULATED_ZERO, output_tokens_details: null },
  "both null": { ...OMITTED_ZERO, cache_creation: null, output_tokens_details: null },
  omitted: OMITTED_ZERO,
  populated: POPULATED_ZERO,
};
const NULLS: Readonly<Record<string, Record<string, null>>> = {
  "null cache_creation": { cache_creation: null },
  "null output_tokens_details": { output_tokens_details: null },
  "both null": { cache_creation: null, output_tokens_details: null },
};

describe("acpRuntime claude-project since: null detail objects and synthetic zero records", () => {
  for (const [name, nulls] of Object.entries(NULLS)) {
    it(`${name} reads as omitted on a priced message, in history and alone`, () => {
      const clean = asst({ id: "msg-new", uuid: "u-new", usage: { ...USAGE, ...nulls } });
      const old = asst({ id: "msg-old", at: AFTER - 5000, usage: { ...USAGE, ...nulls } });
      expect(sinceRows([USER, clean])).toEqual(PRICED);
      expect(sinceRows([old, CLEAN], 1)).toEqual(PRICED);
      expect(sinceRows([old], 1)).toBeNull();
    });
  }

  it("keeps stated writes beside a null cache_creation", () => {
    const usage = { ...USAGE, cache_creation_input_tokens: 1000, cache_creation: null };
    const rated = { "model-a": { ...RATES["model-a"], cacheWrite: 3 } };
    expect(since(text([asst({ id: "m", usage })]), 0, { pricing: rated })).toEqual({
      usage: { ...PRICED.usage, cacheWrite: 1000 },
      costUsd: 0.0105,
    });
    expect(sinceRows([asst({ id: "m", usage })])).toMatchObject({ costUsd: undefined });
  });

  for (const [name, usage] of Object.entries(ZEROES)) {
    it(`a ${name} synthetic zero never charges and never hides the clean row`, () => {
      const [a, b] = [syn("msg-s1", usage), syn("msg-s2", usage, { at: AFTER + 2000 })];
      const hist = syn("msg-h", usage, { at: AFTER - 5000 });
      expect(sinceRows([USER, a, CLEAN])).toEqual(PRICED);
      expect(sinceRows([USER, CLEAN, b])).toEqual(PRICED);
      expect(sinceRows([hist, a, CLEAN, a, b], 1)).toEqual(PRICED);
      expect(since(text([a, CLEAN, b]), 0, withRate)).toEqual(PRICED);
      expect(sinceRows([USER, a, b])).toBeNull();
      expect(sinceRows([hist], 1)).toBeNull();
    });
  }

  it("refuses invalid synthetic evidence even when pricing names the synthetic model", () => {
    const bad = syn("msg-s", { ...NATIVE_ZERO, input_tokens: 42 });
    expect(since(text([bad, CLEAN]), 0, withRate)).toBeNull();
    expect(since(text([CLEAN]), 0, withRate)).toEqual(PRICED);
  });

  it("checks synthetic records outside the window and resolves their aliases", () => {
    const late = syn(
      "msg-late",
      { ...NATIVE_ZERO, cache_read_input_tokens: 1 },
      { at: THROUGH + 1 },
    );
    expect(sinceRows([CLEAN, late])).toBeNull();
    const alias = asst({ uuid: "u-msg-s", model: undefined, usage: OMITTED_ZERO });
    expect(sinceRows([alias, syn("msg-s", NATIVE_ZERO), CLEAN])).toEqual(PRICED);
    expect(sinceRows([syn("msg-s", NATIVE_ZERO), alias, CLEAN])).toEqual(PRICED);
  });

  it("still prices an ordinary zero-usage message", () => {
    const none = asst({ id: "m", usage: OMITTED_ZERO });
    expect(sinceRows([none])).toEqual({ usage: { input: 0, output: 0 }, costUsd: 0 });
    expect(sinceRows([syn("msg-s", OMITTED_ZERO), none])).toEqual({
      usage: { input: 0, output: 0 },
      costUsd: 0,
    });
  });
});

describe("acpRuntime claude-project since: clean intervals", () => {
  it("prices 2000 in, 300 out and 1000 cached reads at 2/10/0.5 per million as $0.0075", () => {
    expect(sinceRows([USER, CLEAN])).toEqual(PRICED);
  });

  it("reads CRLF and a file without a final LF the same as LF", () => {
    expect(since(text([USER, CLEAN], "\r\n"))).toEqual(PRICED);
    expect(since(text([USER, CLEAN]).slice(0, -1))).toEqual(PRICED);
  });

  it("counts the last in-window usage once per streamed message and ignores exact repeats", () => {
    expect(sinceRows([block(1), block(120), block(300), block(300)])).toEqual(PRICED);
  });

  it("keeps history and pre-window identities out, including their later replays", () => {
    const replay = { ...OLD, timestamp: iso(AFTER + 2000) };
    const early = asst({ id: "msg-early", at: AFTER - 1, usage: USAGE });
    const earlyAgain = asst({ id: "msg-early", at: AFTER + 3000, usage: USAGE });
    expect(sinceRows([OLD, replay, early, earlyAgain, CLEAN], 1)).toEqual(PRICED);
    expect(sinceRows([OLD, replay], 1)).toBeNull();
  });

  it("counts the inclusive window [afterMs, throughMs] and excludes later work", () => {
    const result = sinceRows([
      stamped("a", AFTER),
      stamped("b", THROUGH),
      stamped("c", THROUGH + 1),
    ]);
    expect(result).toEqual({
      usage: { input: 4000, output: 600, cacheRead: 2000 },
      costUsd: 0.015,
    });
  });

  it("never charges a UUID alias replay twice, in either order", () => {
    const small = { input_tokens: 50, output_tokens: 5 };
    const histFull = asst({ id: "msg-h", uuid: "u-h", at: AFTER - 10, usage: small });
    const replayUuid = asst({ uuid: "u-h", usage: small });
    const histUuid = asst({ uuid: "u-h", at: AFTER - 10, usage: small });
    const replayFull = asst({ id: "msg-h", uuid: "u-h", usage: small });
    expect(sinceRows([histFull, replayUuid], 1)).toBeNull();
    expect(sinceRows([histUuid, replayFull], 1)).toBeNull();
    expect(sinceRows([histFull, replayUuid, CLEAN], 1)).toEqual(PRICED);
    expect(sinceRows([histUuid, replayFull, CLEAN], 1)).toEqual(PRICED);
  });

  it("resolves a UUID-only record to a primary ID that appears later", () => {
    const first = asst({ uuid: "u-new", usage: { ...USAGE, output_tokens: 10 } });
    expect(sinceRows([first, CLEAN])).toEqual(PRICED);
  });

  it("tells omission from zero and accepts explicit zero rates", () => {
    const omitted = sinceRows([asst({ id: "m", usage: { input_tokens: 10, output_tokens: 1 } })]);
    expect(omitted).toEqual({ usage: { input: 10, output: 1 }, costUsd: 0.00003 });
    const zero = { input_tokens: 10, output_tokens: 1, cache_read_input_tokens: 0 };
    const unrated = { "model-a": { input: 2, output: 10 } };
    expect(since(text([asst({ id: "m", usage: zero })]), 0, { pricing: unrated })).toEqual({
      usage: { input: 10, output: 1, cacheRead: 0 },
      costUsd: undefined,
    });
    expect(sinceRows([asst({ id: "m", usage: zero })])).toEqual({
      usage: { input: 10, output: 1, cacheRead: 0 },
      costUsd: 0.00003,
    });
    const free = { "model-a": { input: 0, output: 0, cacheRead: 0 } };
    expect(since(text([CLEAN]), 0, { pricing: free })).toEqual({ ...PRICED, costUsd: 0 });
  });

  it("prices zero usage at $0 only with a known model and its rates", () => {
    const none = { input_tokens: 0, output_tokens: 0 };
    const zeroUsage = { usage: { input: 0, output: 0 } };
    const known = text([asst({ id: "m", usage: none })]);
    expect(since(known)).toEqual({ ...zeroUsage, costUsd: 0 });
    expect(since(known, 0, { pricing: undefined })).toEqual({ ...zeroUsage, costUsd: undefined });
    const unknown = text([asst({ id: "m", model: "model-z", usage: none })]);
    expect(since(unknown)).toEqual({ ...zeroUsage, costUsd: undefined });
    const modelless = text([asst({ id: "m", model: undefined, usage: none })]);
    expect(since(modelless)).toEqual({ ...zeroUsage, costUsd: undefined });
  });

  it("keeps the last distinct block when an earlier block is replayed later", () => {
    const a = asst({ id: "msg-s", uuid: "u-a", usage: fifty(1) });
    const b = asst({ id: "msg-s", uuid: "u-b", at: AFTER + 2000, usage: fifty(5) });
    const priced = { usage: { input: 50, output: 5 }, costUsd: 0.00015 };
    expect(sinceRows([a, b, a])).toEqual(priced);
    expect(sinceRows([a, b])).toEqual(priced);
  });

  it("takes the pricing model only from records inside the attach window", () => {
    const inWindow = asst({ id: "msg-w", model: undefined, usage: USAGE });
    const late = asst({ id: "msg-w", at: THROUGH + 1, model: "model-a" });
    expect(sinceRows([inWindow, late])).toEqual({ usage: PRICED.usage, costUsd: undefined });
    const named = asst({ id: "msg-w", usage: USAGE });
    expect(sinceRows([named, late])).toEqual(PRICED);
    const lateOther = asst({ id: "msg-w", at: THROUGH + 1, model: "model-b" });
    expect(sinceRows([named, lateOther])).toBeNull();
  });

  it("derives omitted writes from TTL counts and prices 1-hour writes separately", () => {
    const usage = {
      input_tokens: 0,
      output_tokens: 10,
      output_tokens_details: { thinking_tokens: 4 },
      cache_creation: { ephemeral_5m_input_tokens: 1000, ephemeral_1h_input_tokens: 2000 },
    };
    const rated = { "model-a": { input: 2, output: 10, cacheWrite: 3, cacheWrite1h: 6 } };
    expect(since(text([asst({ id: "m", usage })]), 0, { pricing: rated })).toEqual({
      usage: { input: 0, output: 10, cacheWrite: 3000, cacheWrite1h: 2000, thought: 4 },
      costUsd: 0.0151,
    });
    const no1h = { "model-a": { input: 2, output: 10, cacheWrite: 3 } };
    expect(since(text([asst({ id: "m", usage })]), 0, { pricing: no1h })).toMatchObject({
      costUsd: undefined,
    });
  });

  it("sums mixed models and gives tokens without USD when a model or its rates are missing", () => {
    const b = asst({ id: "msg-b", model: "model-b[1m]", usage: USAGE });
    const rates = { ...RATES, "model-b": { input: 4, output: 20, cacheRead: 1 } };
    expect(since(text([CLEAN, b]), 0, { pricing: rates })).toEqual({
      usage: { input: 4000, output: 600, cacheRead: 2000 },
      costUsd: 0.0225,
    });
    expect(sinceRows([CLEAN, b])).toEqual({
      usage: { input: 4000, output: 600, cacheRead: 2000 },
      costUsd: undefined,
    });
    const unknownModel = asst({ id: "msg-u", model: undefined, usage: USAGE });
    expect(sinceRows([unknownModel])).toEqual({ usage: PRICED.usage, costUsd: undefined });
    expect(since(text([CLEAN]), 0, { pricing: undefined })).toEqual({
      usage: PRICED.usage,
      costUsd: undefined,
    });
  });

  it("returns nothing without verified usage, a transcript or the interval context", () => {
    expect(sinceRows([USER, asst({ id: "msg-n" })])).toBeNull();
    expect(since("")).toBeNull();
    const base = { profile: profile(), session: SESSION, workspace: "/host/ws", afterMs: AFTER };
    expect(acpRuntime.dispatch("runtime:since", { ...base, transcript: text([CLEAN]) })).toBeNull();
    const ctx = { cwd: CWD, throughMs: THROUGH, priorLines: 0 };
    expect(acpRuntime.dispatch("runtime:since", { ...base, context: ctx })).toBeNull();
  });
});

const enc = (n: number) => `-w${"x".repeat(n - 2)}`;
const issue = (over: Record<string, unknown>) => {
  const r = acpRuntime.admitCfg(cfg(over));
  return r.ok ? undefined : r.issues[0]?.path;
};
const pathFor = (cwd: string, session = SESSION, over: Record<string, unknown> = {}) =>
  acpRuntime.dispatch("runtime:transcript-path", {
    profile: profile(over),
    session,
    workspace: "/host/ws",
    context: { cwd },
  });

describe("acpRuntime claude-project transcript path", () => {
  it("derives <root>/projects/<encoded cwd>/<session>.jsonl from the context cwd only", () => {
    expect(pathFor(CWD)).toEqual({ path: `${ROOT}/projects/-work-seat-1/${SESSION}.jsonl` });
    expect(pathFor("/a.b_c d/e-f")).toEqual({
      path: `${ROOT}/projects/-a-b-c-d-e-f/${SESSION}.jsonl`,
    });
    expect(pathFor("/wörk/😀")).toEqual({ path: `${ROOT}/projects/-w-rk---/${SESSION}.jsonl` });
  });

  it("keeps 199 and 200 units and hashes beyond 200", () => {
    expect(pathFor(`/w${"x".repeat(197)}`)).toEqual({
      path: `${ROOT}/projects/${enc(199)}/${SESSION}.jsonl`,
    });
    expect(pathFor(`/w${"x".repeat(198)}`)).toEqual({
      path: `${ROOT}/projects/${enc(200)}/${SESSION}.jsonl`,
    });
    expect(pathFor(`/w${"x".repeat(199)}`)).toEqual({
      path: `${ROOT}/projects/${enc(200)}-kqgpqo/${SESSION}.jsonl`,
    });
    expect(pathFor(`/w${"é".repeat(300)}`)).toEqual({
      path: `${ROOT}/projects/-w${"-".repeat(198)}-grcavs/${SESSION}.jsonl`,
    });
  });

  it("refuses unsafe session ids and gives no path without the context", () => {
    for (const s of ["../x", "a/b", ".hidden", "-x", "a b", "a/../b", "a\\b"])
      expect(pathFor(CWD, s)).toEqual({ path: null });
    const base = { profile: profile(), session: SESSION, workspace: "/host/ws" };
    expect(acpRuntime.dispatch("runtime:transcript-path", base)).toEqual({ path: null });
    expect(() =>
      acpRuntime.dispatch("runtime:transcript-path", { ...base, context: { cwd: "rel" } }),
    ).toThrow(/context is invalid/);
  });

  it("refuses a relative or missing root, a combined transcriptDir and other layouts", () => {
    expect(issue({})).toBeUndefined();
    expect(issue({ env: { CLAUDE_CONFIG_DIR: "claude" } })).toEqual(["env", "CLAUDE_CONFIG_DIR"]);
    expect(issue({ env: {} })).toEqual(["env", "CLAUDE_CONFIG_DIR"]);
    expect(issue({ env: undefined })).toEqual(["env", "CLAUDE_CONFIG_DIR"]);
    expect(issue({ transcriptDir: "/t" })).toEqual(["transcriptLayout"]);
    expect(issue({ transcriptLayout: "codex-rollout" })).toEqual(["transcriptLayout"]);
  });

  it("marks only a layout's resume command with its root variable", () => {
    const resume = (over: Record<string, unknown>) =>
      acpRuntime.dispatch("runtime:resume-cmd", {
        profile: profile(over),
        session: SESSION,
        workspace: "/host/ws",
      });
    expect(resume({})).toEqual({
      executable: "claude",
      args: ["--resume", SESSION],
      env: { CLAUDE_CONFIG_DIR: ROOT },
      cwd: "/host/ws",
      transcriptRootEnv: "CLAUDE_CONFIG_DIR",
    });
    const legacy = { transcriptLayout: undefined, transcriptDir: "/t", env: undefined };
    expect(resume(legacy)).toEqual({
      executable: "claude",
      args: ["--resume", SESSION],
      env: undefined,
      cwd: "/host/ws",
    });
    expect(pathFor(CWD, SESSION, legacy)).toEqual({ path: `/t/${SESSION}.jsonl` });
  });
});

describe("runtime hook contexts", () => {
  it("forward through a Guild-shaped wrapper that delegates transcriptPath and since", () => {
    const { transcriptPath, since: sinceHook } = acpRuntime;
    const guild = defineRuntime({
      id: "guild/runtime/acp/1",
      modes: acpRuntime.modes,
      cfg: acpRuntime.cfg,
      start: acpRuntime.start,
      outcome: acpRuntime.outcome,
      resumeCmd: (p, s) => acpRuntime.resumeCmd?.(p, s, "/worktree"),
      ...(transcriptPath ? { transcriptPath } : {}),
      ...(sinceHook ? { since: sinceHook } : {}),
    });
    const args = { profile: profile(), session: SESSION, workspace: "/host/ws" };
    expect(guild.dispatch("runtime:resume-cmd", args)).toMatchObject({
      cwd: "/worktree",
      transcriptRootEnv: "CLAUDE_CONFIG_DIR",
    });
    expect(guild.dispatch("runtime:transcript-path", { ...args, context: { cwd: CWD } })).toEqual(
      pathFor(CWD),
    );
    const context = { cwd: CWD, throughMs: THROUGH, priorLines: 0 };
    const body = text([USER, CLEAN]);
    expect(
      guild.dispatch("runtime:since", { ...args, afterMs: AFTER, transcript: body, context }),
    ).toEqual(PRICED);
  });

  it("keep the three- and five-argument calls without a context and refuse a bad one", () => {
    const calls: number[] = [];
    const probe = defineRuntime({
      id: "acme/runtime/probe/1",
      modes: acpRuntime.modes,
      cfg: acpRuntime.cfg,
      start: acpRuntime.start,
      outcome: acpRuntime.outcome,
      transcriptPath: (...a) => {
        calls.push(a.length);
        return undefined;
      },
      since: (...a) => {
        calls.push(a.length);
        return undefined;
      },
    });
    const args = { profile: profile(), session: SESSION, workspace: "/ws", afterMs: AFTER };
    probe.dispatch("runtime:transcript-path", args);
    probe.dispatch("runtime:since", { ...args, transcript: "x" });
    probe.dispatch("runtime:transcript-path", { ...args, context: { cwd: CWD } });
    const ok = { cwd: CWD, throughMs: AFTER, priorLines: 0 };
    probe.dispatch("runtime:since", { ...args, context: ok });
    expect(calls).toEqual([3, 5, 4, 6]);
    for (const bad of [
      { ...ok, throughMs: AFTER - 1 },
      { ...ok, priorLines: -1 },
      { ...ok, priorLines: 1.5 },
      { ...ok, cwd: "rel" },
      null,
    ])
      expect(() => probe.dispatch("runtime:since", { ...args, context: bad })).toThrow(
        /runtime:since context is invalid/,
      );
  });
});

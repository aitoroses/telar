import { parseIsoUtc } from "../iso.js";
import { defineRuntime, type RuntimePlugin, type TokenUsage } from "../runtime.js";
import type { StandardSchema } from "../standard-schema.js";
import { LAYOUT_ROOT_ENV, type TranscriptLayout, isLayout } from "./acp-transcripts.js";
import { intervalRows, layoutSelector } from "./acp-transcripts.js";

export const ACP_RUNTIME_ID = "telar.std/runtime/acp/1";
export interface AcpModelPrice {
  readonly input: number;
  readonly output: number;
  readonly cacheRead?: number | undefined;
  readonly cacheWrite?: number | undefined;
  readonly cacheWrite1h?: number | undefined;
}
export interface AcpRuntimeCfg {
  readonly executable: string;
  readonly args?: readonly string[] | undefined;
  readonly env?: Readonly<Record<string, string>> | undefined;
  readonly model?: string | undefined;
  readonly pricing?: Readonly<Record<string, AcpModelPrice>> | undefined;
  readonly transcriptDir?: string | undefined;
  readonly transcriptLayout?: "claude-project" | "codex-rollout" | undefined;
  readonly resumeCmd?: readonly string[] | undefined;
  readonly timeoutMs?: number | undefined;
}

type Rec = Readonly<Record<string, unknown>>;
const isRec = (v: unknown): v is Rec => typeof v === "object" && v !== null && !Array.isArray(v);
const isNum = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v) && v >= 0;
const isStr = (v: unknown): v is string => typeof v === "string" && v.trim().length > 0;
const num = (o: Rec, ...ks: string[]): number => ks.map((k) => o[k]).find(isNum) ?? 0;
const KEYS = new Set([
  "executable",
  "args",
  "env",
  "model",
  "pricing",
  "transcriptDir",
  "transcriptLayout",
  "resumeCmd",
  "timeoutMs",
]);
const MIN_TIMEOUT_MS = 1_000;
const MAX_TIMEOUT_MS = 86_400_000;
const isTimeoutMs = (v: unknown): v is number =>
  Number.isInteger(v) && typeof v === "number" && v >= MIN_TIMEOUT_MS && v <= MAX_TIMEOUT_MS;
const bad = (path: string[], message: string) => ({ issues: [{ path, message }] });
const strVal = (v: unknown) => (typeof v === "string" ? v : undefined);

function checkMap<T>(raw: unknown, k: string, fn: (v: unknown) => T | undefined) {
  if (!isRec(raw)) return bad([k], "object");
  const v: Record<string, T> = {};
  for (const [ek, x] of Object.entries(raw)) {
    const val = fn(x);
    if (val === undefined) return bad([k, ek], "invalid");
    v[ek] = val;
  }
  return { v };
}

function checkLayout(tl: unknown, td: unknown, env: Readonly<Record<string, string>> | undefined) {
  if (tl === undefined) return undefined;
  if (!isLayout(tl)) return bad(["transcriptLayout"], '"claude-project" or "codex-rollout"');
  if (td !== undefined) return bad(["transcriptLayout"], "not with transcriptDir");
  const rootEnv = LAYOUT_ROOT_ENV[tl];
  return env?.[rootEnv]?.startsWith("/") ? undefined : bad(["env", rootEnv], "absolute path");
}

const optNum = (v: unknown): v is number | undefined => v === undefined || isNum(v);
const parsePrice = (e: unknown): AcpModelPrice | undefined => {
  if (!isRec(e) || !isNum(e["input"]) || !isNum(e["output"])) return undefined;
  const [cr, cw, cw1h] = [e["cacheRead"], e["cacheWrite"], e["cacheWrite1h"]];
  return optNum(cr) && optNum(cw) && optNum(cw1h)
    ? { input: e["input"], output: e["output"], cacheRead: cr, cacheWrite: cw, cacheWrite1h: cw1h }
    : undefined;
};

const acpCfgSchema: StandardSchema<AcpRuntimeCfg> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate(raw) {
      if (!isRec(raw)) return bad([], "object");
      const unk = Object.keys(raw).find((k) => !KEYS.has(k));
      if (unk) return bad([unk], `unknown ${unk}`);
      const { executable: ex, args: a, env: re, pricing: rp, model: m } = raw;
      const { transcriptDir: td, timeoutMs: tm } = raw;
      if (!isStr(ex)) return bad(["executable"], "string");
      const okA = Array.isArray(a) && a.every((x): x is string => typeof x === "string");
      if (a !== undefined && !okA) return bad(["args"], "string[]");
      const rc = raw["resumeCmd"];
      const okR = Array.isArray(rc) && rc.length > 0 && rc.every((x): x is string => isStr(x));
      if (rc !== undefined && !okR) return bad(["resumeCmd"], "non-empty string[]");
      const env = re === undefined ? undefined : checkMap(re, "env", strVal);
      if (env && "issues" in env) return env;
      const pr = rp === undefined ? undefined : checkMap(rp, "pricing", parsePrice);
      if (pr && "issues" in pr) return pr;
      if (m !== undefined && !isStr(m)) return bad(["model"], "string");
      if (td !== undefined && !isStr(td)) return bad(["transcriptDir"], "string");
      const tl = raw["transcriptLayout"];
      const layoutBad = checkLayout(tl, td, env?.v);
      if (layoutBad) return layoutBad;
      if (tm !== undefined && !isTimeoutMs(tm))
        return bad(["timeoutMs"], `integer from ${MIN_TIMEOUT_MS} to ${MAX_TIMEOUT_MS}`);
      const [args, model] = [okA ? a : undefined, isStr(m) ? m : undefined];
      const transcriptDir = isStr(td) ? td : undefined;
      const timeoutMs = isTimeoutMs(tm) ? tm : undefined;
      const value = { executable: ex, args, env: env?.v, pricing: pr?.v, model, transcriptDir };
      const layout = isLayout(tl) ? { transcriptLayout: tl } : {};
      return { value: { ...value, ...layout, timeoutMs, ...(okR ? { resumeCmd: rc } : {}) } };
    },
  },
};

const TOKEN_KEYS = [
  "inputTokens",
  "outputTokens",
  "cachedReadTokens",
  "cachedInputTokens",
  "cachedWriteTokens",
  "cacheWriteInputTokens",
  "thoughtTokens",
  "reasoningOutputTokens",
];
const hasTokenFields = (rec: Rec): boolean => TOKEN_KEYS.some((k) => isNum(rec[k]));

function usagePayload(
  promptResult: unknown,
  rpcError: { readonly data?: unknown } | undefined,
): unknown {
  if (promptResult !== undefined && promptResult !== null) return promptResult;
  const data = rpcError && isRec(rpcError.data) ? rpcError.data : undefined;
  if (!data) return undefined;
  if (isRec(data["_meta"]) || isRec(data["usage"])) return data;
  return hasTokenFields(data) ? { usage: data, model: data["model"] } : undefined;
}

function priceTurn(raw: unknown, currentModel: string | undefined, cfg: AcpRuntimeCfg) {
  const rows: [string | undefined, Rec][] = [];
  if (isRec(raw)) {
    const m = raw["_meta"];
    const q = isRec(m) && isRec(m["quota"]) ? m["quota"] : undefined;
    for (const x of q && Array.isArray(q["model_usage"]) ? q["model_usage"] : [])
      if (isRec(x) && typeof x["model"] === "string" && isRec(x["token_count"]))
        rows.push([x["model"], x["token_count"]]);
    const fallbackModel = currentModel ?? pickStr(raw, "model") ?? cfg.model;
    if (!rows.length && isRec(raw["usage"])) rows.push([fallbackModel, raw["usage"]]);
  }
  return sumRows(rows, cfg, false);
}

function rowTokens(r: Rec): number[] {
  const [i, o] = [num(r, "inputTokens", "input_tokens"), num(r, "outputTokens", "output_tokens")];
  const cr = num(r, "cachedReadTokens", "cachedInputTokens", "cache_read_input_tokens");
  const ttl = isRec(r["cache_creation"]) ? r["cache_creation"] : {};
  const [w5m, w1h] = [num(ttl, "ephemeral_5m_input_tokens"), num(ttl, "ephemeral_1h_input_tokens")];
  const total = num(r, "cachedWriteTokens", "cacheWriteInputTokens", "cache_creation_input_tokens");
  const th = num(r, "thoughtTokens", "reasoningOutputTokens", "thinking_tokens");
  return [i, o, cr, Math.max(total, w5m + w1h), th, w1h];
}

function rowCost(model: string | undefined, t: number[], cfg: AcpRuntimeCfg, strict: boolean) {
  const [i = 0, o = 0, cr = 0, cw = 0, , w1h = 0] = t;
  const b = model?.split("[")[0] ?? "";
  const p = model && cfg.pricing ? (cfg.pricing[model] ?? cfg.pricing[b]) : undefined;
  if (!p || (w1h > 0 && p.cacheWrite1h === undefined)) return undefined;
  const unrated = (cr > 0 && p.cacheRead === undefined) || (cw > w1h && p.cacheWrite === undefined);
  if (strict && unrated) return undefined;
  const writes = (cw - w1h) * (p.cacheWrite ?? 0) + w1h * (p.cacheWrite1h ?? 0);
  return (i * p.input + o * p.output + cr * (p.cacheRead ?? 0) + writes) / 1e6;
}

function sumRows(rows: readonly [string | undefined, Rec][], cfg: AcpRuntimeCfg, strict: boolean) {
  const t = [0, 0, 0, 0, 0, 0];
  let [cost, ok]: [number, boolean] = [0, rows.length > 0];
  for (const [model, r] of rows) {
    const rt = rowTokens(r);
    rt.forEach((n, k) => (t[k] = (t[k] ?? 0) + n));
    const c = rowCost(model, rt, cfg, strict);
    if (c === undefined) ok = false;
    else cost += c;
  }
  const usage: TokenUsage = {
    input: t[0] ?? 0,
    output: t[1] ?? 0,
    cacheRead: t[2] || undefined,
    cacheWrite: t[3] || undefined,
    thought: t[4] || undefined,
    cacheWrite1h: t[5] || undefined,
  };
  return { usage, costUsd: ok ? cost : undefined, hasUsage: rows.length > 0 };
}

const LIMITED_STOPS = new Set([
  "limited",
  "rate_limited",
  "rate_limit",
  "quota_exceeded",
  "resource_exhausted",
]);
const RATE_LIMIT_RE =
  /rate[\s_-]?limit|too many requests|\b429\b|quota[\s_-]?exceeded|resource[\s_-]?exhausted|usage[\s_-]?limit/i;
const RETRY_AFTER_RE = /retry[\s_-]?after[:=\s]+(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z)/i;

function pickStr(rec: Rec | undefined, ...keys: string[]): string | undefined {
  if (!rec) return undefined;
  for (const k of keys) {
    const v = rec[k];
    if (isStr(v)) return v;
  }
  return undefined;
}

function readRetryAfter(raw: Rec): string | undefined {
  const meta = isRec(raw["_meta"]) ? raw["_meta"] : undefined;
  const quota = meta && isRec(meta["quota"]) ? meta["quota"] : undefined;
  return (
    pickStr(raw, "retryAfter", "retry_after") ??
    pickStr(meta, "retryAfter", "retry_after") ??
    pickStr(quota, "retryAfter", "retry_after")
  );
}

function isStructuredRateLimit(
  rpcError:
    | {
        readonly code?: number | undefined;
        readonly message?: string | undefined;
        readonly data?: unknown;
      }
    | undefined,
): boolean {
  if (!rpcError) return false;
  if (rpcError.code === 429) return true;
  if (rpcError.message !== undefined && RATE_LIMIT_RE.test(rpcError.message)) return true;
  const data = isRec(rpcError.data) ? rpcError.data : undefined;
  if (!data) return false;
  if (data["code"] === 429 || data["status"] === 429 || data["httpStatus"] === 429) return true;
  const code = pickStr(data, "code");
  if (code !== undefined && LIMITED_STOPS.has(code.toLowerCase())) return true;
  const tag = pickStr(data, "type", "reason", "error");
  return tag !== undefined && RATE_LIMIT_RE.test(tag);
}

function readErrorRetryAfter(
  error: string | undefined,
  rpcError:
    | {
        readonly code?: number | undefined;
        readonly message?: string | undefined;
        readonly data?: unknown;
      }
    | undefined,
): string | undefined {
  const data = rpcError && isRec(rpcError.data) ? rpcError.data : undefined;
  return (
    pickStr(data, "retryAfter", "retry_after") ??
    (error !== undefined ? RETRY_AFTER_RE.exec(error)?.[1] : undefined)
  );
}

function priceRows(
  rows: readonly { model: string | undefined; token_count: Rec }[],
  cfg: AcpRuntimeCfg,
) {
  const p = priceTurn({ _meta: { quota: { model_usage: rows } } }, undefined, cfg);
  return { usage: p.hasUsage ? p.usage : undefined, costUsd: p.costUsd };
}

function parseSince(tr: string | undefined, afterMs: number, cfg: AcpRuntimeCfg) {
  if (!tr) return undefined;
  const rows: { model: string; token_count: Rec }[] = [];
  for (const line of tr.split(/\r?\n/)) {
    let e: unknown;
    try {
      e = line.trim() ? JSON.parse(line) : undefined;
    } catch {
      continue;
    }
    if (!isRec(e)) continue;
    const rawAt = e["atMs"] ?? e["timestamp"] ?? e["ts"] ?? e["at"];
    const at = isNum(rawAt) ? rawAt : typeof rawAt === "string" ? parseIsoUtc(rawAt) : undefined;
    if (at === undefined || at < afterMs) continue;
    const msg = isRec(e["message"]) ? e["message"] : e;
    const m = (isStr(msg["model"]) && msg["model"]) || cfg.model || "";
    if (isRec(msg["usage"])) rows.push({ model: m, token_count: msg["usage"] });
  }
  return rows.length ? priceRows(rows, cfg) : undefined;
}

export const acpRuntime: RuntimePlugin<typeof ACP_RUNTIME_ID, AcpRuntimeCfg> = defineRuntime({
  id: ACP_RUNTIME_ID,
  modes: ["turn", "live"],
  cfg: acpCfgSchema,
  start({ profile: { cfg: c }, workspace: cwd }) {
    const { executable, args, env, timeoutMs } = c;
    return { transport: "acp", executable, args, env, cwd, timeoutMs };
  },
  outcome({ profile, session, text, currentModel, asked, promptResult, error, rpcError }) {
    const { usage, costUsd, hasUsage } = priceTurn(
      usagePayload(promptResult, rpcError),
      currentModel,
      profile.cfg,
    );
    if (asked !== undefined) {
      return { kind: "asked", session: session ?? "", question: asked, usage, costUsd };
    }
    if (error !== undefined || rpcError !== undefined) {
      const reason = error ?? rpcError?.message ?? "ACP RPC error";
      if (isStructuredRateLimit(rpcError) || (error !== undefined && RATE_LIMIT_RE.test(error))) {
        const retryAfter = readErrorRetryAfter(error, rpcError);
        return {
          kind: "limited",
          session,
          ...(retryAfter ? { retryAfter } : {}),
          reason,
          ...(hasUsage ? { usage, costUsd } : {}),
        };
      }
      return hasUsage
        ? { kind: "failed", session, reason, usage, costUsd }
        : { kind: "failed", session, reason };
    }
    const sr = isRec(promptResult) ? promptResult["stopReason"] : undefined;
    if (typeof sr === "string" && LIMITED_STOPS.has(sr.toLowerCase())) {
      const rec = isRec(promptResult) ? promptResult : {};
      const meta = isRec(rec["_meta"]) ? rec["_meta"] : undefined;
      const retryAfter = readRetryAfter(rec);
      const reason = pickStr(rec, "reason") ?? pickStr(meta, "reason") ?? `ACP stopReason: ${sr}`;
      return {
        kind: "limited",
        session,
        ...(retryAfter ? { retryAfter } : {}),
        reason,
        ...(hasUsage ? { usage, costUsd } : {}),
      };
    }
    if (typeof sr === "string" && sr !== "end_turn") {
      const reason = `ACP stopReason: ${sr}`;
      return hasUsage
        ? { kind: "failed", session, reason, usage, costUsd }
        : { kind: "failed", session, reason };
    }
    return { kind: "done", session: session ?? "", text, usage, costUsd };
  },
  transcriptPath({ cfg }, session, _ws, context) {
    const layout: TranscriptLayout | undefined = cfg.transcriptLayout;
    if (layout) return context && layoutSelector(layout, cfg.env, session, context.cwd);
    return cfg.transcriptDir
      ? `${cfg.transcriptDir.replace(/\/+$/, "")}/${session}.jsonl`
      : undefined;
  },
  resumeCmd({ cfg }, session, workspace) {
    if (!cfg.resumeCmd?.length) return undefined;
    const [executable, ...args] = cfg.resumeCmd.map((p) =>
      p.replaceAll("{session}", () => session),
    );
    return executable ? { executable, args, env: cfg.env, cwd: workspace } : undefined;
  },
  since({ cfg }, session, _w, afterMs, transcript, context) {
    if (!cfg.transcriptLayout) return parseSince(transcript, afterMs, cfg);
    if (!context || transcript === undefined) return undefined;
    const iv = intervalRows(cfg.transcriptLayout, transcript, session, afterMs, context, cfg.model);
    if (!iv || iv.rows.length === 0) return undefined;
    const priced = sumRows(
      iv.rows.map((r) => [r.model, r.token_count]),
      cfg,
      true,
    );
    return { usage: priced.usage, costUsd: iv.tainted ? undefined : priced.costUsd };
  },
});

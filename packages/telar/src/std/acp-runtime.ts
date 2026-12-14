import { parseIsoUtc } from "../iso.js";
import { defineRuntime, RuntimeError, type RuntimePlugin, type TokenUsage } from "../runtime.js";
import type { StandardSchema } from "../standard-schema.js";
import {
  type ClaudeMessage,
  claudeConversationItems,
  claudeConversationStream,
  claudeIntervalMessages,
  claudeSessionPath,
} from "./claude-transcript.js";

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
  readonly transcriptLayout?: "claude-project" | undefined;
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

const CLAUDE_ROOT_ENV = "CLAUDE_CONFIG_DIR";
function checkLayout(tl: unknown, td: unknown, env: Readonly<Record<string, string>> | undefined) {
  if (tl === undefined) return undefined;
  if (tl !== "claude-project") return bad(["transcriptLayout"], '"claude-project"');
  if (td !== undefined) return bad(["transcriptLayout"], "not with transcriptDir");
  const root = env?.[CLAUDE_ROOT_ENV];
  return root?.startsWith("/") ? undefined : bad(["env", CLAUDE_ROOT_ENV], "absolute path");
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
      const layoutIssue = checkLayout(raw["transcriptLayout"], td, env?.v);
      if (layoutIssue) return layoutIssue;
      if (tm !== undefined && !isTimeoutMs(tm))
        return bad(["timeoutMs"], `integer from ${MIN_TIMEOUT_MS} to ${MAX_TIMEOUT_MS}`);
      const [args, model] = [okA ? a : undefined, isStr(m) ? m : undefined];
      const transcriptDir = isStr(td) ? td : undefined;
      const timeoutMs = isTimeoutMs(tm) ? tm : undefined;
      const value = { executable: ex, args, env: env?.v, pricing: pr?.v, model, transcriptDir };
      const layout = raw["transcriptLayout"] ? { transcriptLayout: "claude-project" as const } : {};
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

const rateFor = (model: string | undefined, cfg: AcpRuntimeCfg) =>
  model && cfg.pricing ? (cfg.pricing[model] ?? cfg.pricing[model.split("[")[0] ?? ""]) : undefined;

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
  const t = [0, 0, 0, 0, 0, 0];
  let [cost, ok] = [0, rows.length > 0];
  for (const [model, r] of rows) {
    const [i, o] = [num(r, "inputTokens", "input_tokens"), num(r, "outputTokens", "output_tokens")];
    const cr = num(r, "cachedReadTokens", "cachedInputTokens", "cache_read_input_tokens");
    const ttl = isRec(r["cache_creation"]) ? r["cache_creation"] : {};
    const [w5m, w1h] = [
      num(ttl, "ephemeral_5m_input_tokens"),
      num(ttl, "ephemeral_1h_input_tokens"),
    ];
    const total = num(
      r,
      "cachedWriteTokens",
      "cacheWriteInputTokens",
      "cache_creation_input_tokens",
    );
    const cw = Math.max(total, w5m + w1h);
    const th = num(r, "thoughtTokens", "reasoningOutputTokens", "thinking_tokens");
    [i, o, cr, cw, th, w1h].forEach((n, k) => (t[k] = (t[k] ?? 0) + n));
    const p = rateFor(model, cfg);
    if (!p || (w1h > 0 && p.cacheWrite1h === undefined)) ok = false;
    else {
      const writes = (cw - w1h) * (p.cacheWrite ?? 0) + w1h * (p.cacheWrite1h ?? 0);
      cost += (i * p.input + o * p.output + cr * (p.cacheRead ?? 0) + writes) / 1e6;
    }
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
const PROVIDER_LIMIT_CODES = new Set([-32003, -32603]);
const WEEKLY_LIMIT_RE =
  /^(?:Internal error: )?You['’]ve hit your weekly limit · resets (?=[^\r\n\u0085\u2028\u2029]*\S)[^\r\n\u0085\u2028\u2029]+$/;
const SPEND_LIMIT_RE =
  /^(Internal error: )?You['’]ve hit your individual spend limit · run \/usage-credits to raise it, or visit https:\/\/claude\.ai\/admin-settings\/usage · your 5-hour limit resets (?:1[0-2]|[1-9])(?::[0-5]\d)?[ap]m \([A-Z][A-Za-z_]*(?:\/[A-Za-z0-9_+-]+)*\)$/;
function isProviderLimit(code: number | undefined, msg: string | undefined): boolean {
  if (code === undefined || !PROVIDER_LIMIT_CODES.has(code)) return false;
  if (WEEKLY_LIMIT_RE.test(msg ?? "")) return true;
  const spend = SPEND_LIMIT_RE.exec(msg ?? "");
  return spend !== null && (spend[1] !== undefined) === (code === -32603);
}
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
  if (isProviderLimit(rpcError.code, rpcError.message)) return true;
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
  if (!rows.length) return undefined;
  const p = priceTurn({ _meta: { quota: { model_usage: rows } } }, undefined, cfg);
  return { usage: p.hasUsage ? p.usage : undefined, costUsd: p.costUsd };
}

function claudeCost({ model, usage: u }: ClaudeMessage, cfg: AcpRuntimeCfg) {
  const p = rateFor(model, cfg);
  if (!p) return undefined;
  const w1h = u.cacheWrite1h ?? 0;
  const charged: [number | undefined, number | undefined][] = [
    [u.input, p.input],
    [u.output, p.output],
    [u.cacheRead, p.cacheRead],
    [u.cacheWrite === undefined ? undefined : u.cacheWrite - w1h, p.cacheWrite],
    [u.cacheWrite1h, p.cacheWrite1h],
  ];
  let cost = 0;
  for (const [n, rate] of charged) {
    if (n === undefined) continue;
    if (rate === undefined) return undefined;
    cost += n * rate;
  }
  return cost / 1e6;
}

const USAGE_KEYS = [
  "input",
  "output",
  "cacheRead",
  "cacheWrite",
  "cacheWrite1h",
  "thought",
] as const;
function priceClaude(msgs: readonly ClaudeMessage[] | undefined, cfg: AcpRuntimeCfg) {
  if (!msgs) return undefined;
  const sums: Partial<Record<(typeof USAGE_KEYS)[number], number>> = {};
  for (const { usage } of msgs)
    for (const k of USAGE_KEYS) {
      const n = usage[k];
      if (n !== undefined) sums[k] = (sums[k] ?? 0) + n;
    }
  if (!Object.values(sums).every(Number.isSafeInteger)) return undefined;
  const costs = msgs.map((m) => claudeCost(m, cfg));
  const known = costs.every((c) => c !== undefined);
  const usage: TokenUsage = { ...sums, input: sums.input ?? 0, output: sums.output ?? 0 };
  return { usage, costUsd: known ? costs.reduce((a, c) => a + c, 0) : undefined };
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
    const root = cfg.env?.[CLAUDE_ROOT_ENV];
    if (cfg.transcriptLayout)
      return root && context && claudeSessionPath(root, session, context.cwd);
    return cfg.transcriptDir
      ? `${cfg.transcriptDir.replace(/\/+$/, "")}/${session}.jsonl`
      : undefined;
  },
  resumeCmd({ cfg }, session, workspace) {
    if (!cfg.resumeCmd?.length) return undefined;
    const [executable, ...args] = cfg.resumeCmd.map((p) =>
      p.replaceAll("{session}", () => session),
    );
    if (!executable) return undefined;
    const marker = cfg.transcriptLayout ? { transcriptRootEnv: CLAUDE_ROOT_ENV } : {};
    return { executable, args, env: cfg.env, cwd: workspace, ...marker };
  },
  since({ cfg }, session, _w, afterMs, transcript, context) {
    if (!cfg.transcriptLayout) return parseSince(transcript, afterMs, cfg);
    if (!context || transcript === undefined) return undefined;
    return priceClaude(claudeIntervalMessages(transcript, session, { ...context, afterMs }), cfg);
  },
  history({ session, cwd, transcript, state }) {
    if (state !== undefined) {
      const streamed = claudeConversationStream(transcript, session, cwd, state);
      if (!streamed)
        throw new RuntimeError("INVALID_HISTORY", "the Claude transcript is not valid");
      return streamed;
    }
    const items = claudeConversationItems(transcript, session, cwd);
    if (!items) throw new RuntimeError("INVALID_HISTORY", "the Claude transcript is not valid");
    return items;
  },
});

import { parseIsoUtc } from "../iso.js";
import type { TranscriptSelector } from "../runtime.js";

export type TranscriptLayout = "claude-project" | "codex-rollout";
export const LAYOUT_ROOT_ENV: Readonly<Record<TranscriptLayout, string>> = {
  "claude-project": "CLAUDE_CONFIG_DIR",
  "codex-rollout": "CODEX_HOME",
};
export interface IntervalContext {
  readonly cwd: string;
  readonly throughMs: number;
  readonly priorLines: number;
}
export type UsageRow = { readonly model: string | undefined; readonly token_count: Rec };

type Rec = Readonly<Record<string, unknown>>;
const isRec = (v: unknown): v is Rec => typeof v === "object" && v !== null && !Array.isArray(v);
const isCount = (v: unknown): v is number =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const text = (o: Rec | undefined, k: string) => (o && typeof o[k] === "string" ? o[k] : undefined);
const SAFE_SESSION = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
const MAX_DIR = 200;
export const isLayout = (v: unknown): v is TranscriptLayout =>
  typeof v === "string" && Object.hasOwn(LAYOUT_ROOT_ENV, v);

export function claudeProjectDir(cwd: string): string {
  const dir = cwd.replace(/[^a-zA-Z0-9]/g, "-");
  if (dir.length <= MAX_DIR) return dir;
  let h = 0;
  for (let i = 0; i < cwd.length; i++) h = (Math.imul(h, 31) + cwd.charCodeAt(i)) | 0;
  return `${dir.slice(0, MAX_DIR)}-${Math.abs(h).toString(36)}`;
}

export function layoutSelector(
  layout: TranscriptLayout,
  env: Readonly<Record<string, string>> | undefined,
  session: string,
  cwd: string,
): TranscriptSelector | undefined {
  const rootEnv = LAYOUT_ROOT_ENV[layout];
  const root = env?.[rootEnv];
  if (!root?.startsWith("/") || !SAFE_SESSION.test(session)) return undefined;
  return layout === "claude-project"
    ? {
        kind: "exact",
        root,
        rootEnv,
        relative: `projects/${claudeProjectDir(cwd)}/${session}.jsonl`,
      }
    : {
        kind: "dated",
        root,
        rootEnv,
        dir: "sessions",
        prefix: "rollout-",
        suffix: `-${session}.jsonl`,
      };
}

interface Line {
  readonly row: Rec;
  readonly fresh: boolean;
  readonly placed: boolean;
  readonly inWindow: boolean;
}

function readLines(tr: string, afterMs: number, ctx: IntervalContext): Line[] | undefined {
  const out: Line[] = [];
  for (const [i, raw] of tr.split("\n").entries()) {
    if (!raw.trim()) continue;
    let row: unknown;
    try {
      row = JSON.parse(raw);
    } catch {
      return undefined;
    }
    if (!isRec(row)) return undefined;
    const ts = text(row, "timestamp");
    const at = ts === undefined ? undefined : parseIsoUtc(ts);
    const inWindow = at !== undefined && at >= afterMs && at <= ctx.throughMs;
    out.push({ row, fresh: i >= ctx.priorLines, placed: at !== undefined, inWindow });
  }
  return out;
}

const absent = (v: unknown) => v === undefined || v === null;
const optCount = (v: unknown) => (absent(v) ? 0 : isCount(v) ? v : undefined);
const optRec = (v: unknown) => (absent(v) ? {} : isRec(v) ? v : undefined);

function claudeUsage(u: unknown): Rec | undefined {
  if (!isRec(u) || !isCount(u["input_tokens"]) || !isCount(u["output_tokens"])) return undefined;
  const [ttl, det] = [optRec(u["cache_creation"]), optRec(u["output_tokens_details"])];
  if (!ttl || !det) return undefined;
  const w5m = optCount(ttl["ephemeral_5m_input_tokens"]);
  const w1h = optCount(ttl["ephemeral_1h_input_tokens"]);
  const [read, thought] = [
    optCount(u["cache_read_input_tokens"]),
    optCount(det["thinking_tokens"]),
  ];
  const stated = u["cache_creation_input_tokens"];
  if (w5m === undefined || w1h === undefined || read === undefined || thought === undefined)
    return undefined;
  const writes = absent(stated) ? w5m + w1h : isCount(stated) ? stated : -1;
  if (writes < w5m + w1h || thought > u["output_tokens"]) return undefined;
  return {
    inputTokens: u["input_tokens"],
    outputTokens: u["output_tokens"],
    cachedReadTokens: read,
    cachedWriteTokens: writes,
    cache_creation: { ephemeral_5m_input_tokens: w5m, ephemeral_1h_input_tokens: w1h },
    thoughtTokens: thought,
  };
}

const claudeIdentity = (row: Rec, session: string, ctx: IntervalContext) =>
  (absent(row["sessionId"]) || row["sessionId"] === session) &&
  (absent(row["cwd"]) || row["cwd"] === ctx.cwd);

function claudeRows(
  lines: readonly Line[],
  session: string,
  ctx: IntervalContext,
): UsageRow[] | undefined {
  const [seen, models, last] = [
    new Set<string>(),
    new Map<string, string>(),
    new Map<string, Rec>(),
  ];
  for (const { row, fresh, placed, inWindow } of lines) {
    const msg = isRec(row["message"]) ? row["message"] : undefined;
    const id = text(msg, "id") ?? text(row, "uuid");
    if (!fresh) {
      if (id !== undefined) seen.add(id);
      continue;
    }
    if (!claudeIdentity(row, session, ctx)) return undefined;
    if (row["type"] !== "assistant") continue;
    if (!placed || id === undefined) return undefined;
    const model = text(msg, "model");
    const known = models.get(id);
    if (model !== undefined && known !== undefined && known !== model) return undefined;
    if (model !== undefined) models.set(id, model);
    if (msg?.["usage"] === undefined) continue;
    const usage = claudeUsage(msg["usage"]);
    if (!usage) return undefined;
    if (inWindow && !seen.has(id)) last.set(id, usage);
  }
  return [...last].map(([id, token_count]) => ({ model: models.get(id), token_count }));
}

const CODEX_COUNTS = [
  "input_tokens",
  "cached_input_tokens",
  "cache_write_input_tokens",
  "output_tokens",
  "reasoning_output_tokens",
] as const;
type Counts = readonly number[];
const at = (c: Counts, k: number) => c[k] ?? 0;
const counts = (v: unknown): Counts | undefined => {
  if (!isRec(v)) return undefined;
  const c = CODEX_COUNTS.map((k) => v[k]);
  return c.every(isCount) ? c : undefined;
};
const same = (a: Counts, b: Counts) => a.every((n, k) => n === b[k]);
const minus = (a: Counts, b: Counts) => a.map((n, k) => n - at(b, k));
const consistent = (c: Counts) =>
  c.every((n) => n >= 0) && at(c, 1) <= at(c, 0) && at(c, 2) <= at(c, 0) && at(c, 4) <= at(c, 3);

interface Snapshot {
  readonly total: Counts;
  readonly last: Counts | undefined;
}

function snapshot(info: unknown): Snapshot | undefined {
  if (!isRec(info)) return undefined;
  const total = counts(info["total_token_usage"]);
  const rawLast = info["last_token_usage"];
  const last = absent(rawLast) ? undefined : counts(rawLast);
  if (!total || !consistent(total) || (!absent(rawLast) && !last)) return undefined;
  return !last || (consistent(last) && consistent(minus(total, last)))
    ? { total, last }
    : undefined;
}

interface Seen {
  readonly total: Counts;
  readonly step: Counts | undefined;
}

interface CodexState {
  readonly fallback: string | undefined;
  model: string | undefined;
  prev: Seen | undefined;
  turn: boolean;
  meta: boolean;
  readonly sums: Map<string | undefined, number[]>;
}

function codexStep(s: CodexState, { total, last }: Snapshot, { fresh, inWindow }: Line): boolean {
  const prev = s.prev;
  if (prev && same(total, prev.total)) return !last || !prev.step || same(last, prev.step);
  let step: Counts | undefined;
  if (prev) step = minus(total, prev.total);
  else if (fresh) step = last && (same(total, last) || s.turn) ? last : undefined;
  if (prev || fresh) {
    if (!step || !consistent(step) || (last && !same(last, step))) return false;
  }
  s.prev = { total, step: last ?? step };
  if (step && fresh && inWindow) {
    const sum = s.sums.get(s.model) ?? [0, 0, 0, 0, 0];
    s.sums.set(
      s.model,
      sum.map((n, k) => n + at(step, k)),
    );
  }
  return true;
}

function codexLine(s: CodexState, line: Line, session: string, ctx: IntervalContext): boolean {
  const { row, fresh, placed, inWindow } = line;
  const p = isRec(row["payload"]) ? row["payload"] : {};
  const type = row["type"];
  if (type === "session_meta") {
    s.meta = true;
    return p["id"] === session && p["cwd"] === ctx.cwd;
  }
  if (type === "turn_context") {
    if (fresh && (!placed || p["cwd"] !== ctx.cwd)) return false;
    s.model = text(p, "model") ?? s.fallback;
    s.turn ||= fresh && inWindow;
    return true;
  }
  if (type !== "event_msg" || p["type"] !== "token_count" || absent(p["info"])) return true;
  const snap = snapshot(p["info"]);
  return snap !== undefined && (placed || !fresh) && codexStep(s, snap, line);
}

function codexRows(
  lines: readonly Line[],
  session: string,
  ctx: IntervalContext,
  fallback: string | undefined,
): UsageRow[] | undefined {
  const s: CodexState = {
    fallback,
    model: fallback,
    prev: undefined,
    turn: false,
    meta: false,
    sums: new Map(),
  };
  for (const line of lines) if (!codexLine(s, line, session, ctx)) return undefined;
  if (!s.meta) return undefined;
  return [...s.sums].map(
    ([model, [input = 0, cached = 0, writes = 0, output = 0, thought = 0]]) => ({
      model,
      token_count: {
        inputTokens: input - cached,
        cachedReadTokens: cached,
        cachedWriteTokens: writes,
        outputTokens: output,
        thoughtTokens: thought,
      },
    }),
  );
}

export function intervalRows(
  layout: TranscriptLayout,
  tr: string,
  session: string,
  afterMs: number,
  ctx: IntervalContext,
  model: string | undefined,
): readonly UsageRow[] | undefined {
  const lines = readLines(tr, afterMs, ctx);
  if (!lines) return undefined;
  return layout === "claude-project"
    ? claudeRows(lines, session, ctx)
    : codexRows(lines, session, ctx, model);
}

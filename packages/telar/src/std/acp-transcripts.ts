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
const CONFLICT = Symbol("conflict");
type Rows = readonly UsageRow[] | typeof CONFLICT;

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
  readonly inWindow: boolean;
}

function readLines(tr: string, afterMs: number, ctx: IntervalContext): Line[] | typeof CONFLICT {
  const out: Line[] = [];
  for (const [i, raw] of tr.split("\n").entries()) {
    if (!raw.trim()) continue;
    let row: unknown;
    try {
      row = JSON.parse(raw);
    } catch {
      row = undefined;
    }
    const fresh = i >= ctx.priorLines;
    if (!isRec(row)) {
      if (fresh) return CONFLICT;
      continue;
    }
    const ts = text(row, "timestamp");
    const at = ts === undefined ? undefined : parseIsoUtc(ts);
    const inWindow = at !== undefined && at >= afterMs && at <= ctx.throughMs;
    out.push({ row, fresh, inWindow });
  }
  return out;
}

const CLAUDE_COUNTS = ["input_tokens", "output_tokens"];
const CLAUDE_CACHE = ["cache_read_input_tokens", "cache_creation_input_tokens"];
const optCount = (v: unknown) => v === undefined || v === null || isCount(v);
const validClaudeUsage = (u: Rec): boolean => {
  const ttl = u["cache_creation"];
  const ttlOk = ttl === undefined || (isRec(ttl) && Object.values(ttl).every(optCount));
  return (
    ttlOk && CLAUDE_COUNTS.every((k) => isCount(u[k])) && CLAUDE_CACHE.every((k) => optCount(u[k]))
  );
};

function claudeRows(lines: readonly Line[], session: string, ctx: IntervalContext): Rows {
  const seen = new Set<string>();
  const mixed = new Set<string>();
  const last = new Map<string, UsageRow>();
  for (const { row, fresh, inWindow } of lines) {
    const msg = isRec(row["message"]) ? row["message"] : undefined;
    const id = text(msg, "id") ?? text(row, "uuid");
    if (!fresh) {
      if (id !== undefined) seen.add(id);
      continue;
    }
    const [sid, cwd] = [row["sessionId"], row["cwd"]];
    if ((sid !== undefined && sid !== session) || (cwd !== undefined && cwd !== ctx.cwd))
      return CONFLICT;
    const usage = msg?.["usage"];
    const counted = row["type"] === "assistant" && inWindow && id !== undefined && !seen.has(id);
    if (!counted || !isRec(usage)) continue;
    if (!validClaudeUsage(usage)) return CONFLICT;
    const model = text(msg, "model");
    const prev = last.get(id);
    if (prev && prev.model !== model) mixed.add(id);
    last.set(id, { model, token_count: usage });
  }
  return [...last].map(([id, r]) => (mixed.has(id) ? { ...r, model: undefined } : r));
}

const CODEX_COUNTS = [
  "input_tokens",
  "cached_input_tokens",
  "cache_write_input_tokens",
  "output_tokens",
  "reasoning_output_tokens",
] as const;
type Counts = readonly number[];
const counts = (v: unknown): Counts | undefined => {
  if (!isRec(v)) return undefined;
  const c = CODEX_COUNTS.map((k) => v[k]);
  return c.every(isCount) ? c : undefined;
};
const same = (a: Counts, b: Counts) => a.every((n, k) => n === b[k]);
const fits = (part: Counts, whole: Counts) => part.every((n, k) => n <= (whole[k] ?? 0));

interface CodexState {
  readonly fallback: string | undefined;
  model: string | undefined;
  base: Counts | undefined;
  turn: boolean;
  meta: boolean;
  readonly sums: Map<string | undefined, number[]>;
}

function codexStep(s: CodexState, total: Counts, last: Counts | undefined): Counts | undefined {
  const prev = s.base;
  if (!prev) return last && fits(last, total) && (same(total, last) || s.turn) ? last : undefined;
  const step = total.map((n, k) => n - (prev[k] ?? 0));
  return step.some((n) => n < 0) || (last && !same(last, step)) ? undefined : step;
}

function codexAdvance(s: CodexState, info: Rec, line: Line): boolean {
  const total = counts(info["total_token_usage"]);
  const rawLast = info["last_token_usage"];
  const hasLast = rawLast !== undefined && rawLast !== null;
  const last = hasLast ? counts(rawLast) : undefined;
  if (!total || (hasLast && !last)) return false;
  if (!line.fresh || (s.base && same(total, s.base))) {
    s.base = total;
    return true;
  }
  const step = codexStep(s, total, last);
  s.base = total;
  if (!step || (step[1] ?? 0) > (step[0] ?? 0)) return false;
  if (!line.inWindow) return true;
  const sum = s.sums.get(s.model) ?? [0, 0, 0, 0, 0];
  s.sums.set(
    s.model,
    sum.map((n, k) => n + (step[k] ?? 0)),
  );
  return true;
}

function codexLine(s: CodexState, line: Line, session: string, ctx: IntervalContext): boolean {
  const p = isRec(line.row["payload"]) ? line.row["payload"] : {};
  const type = line.row["type"];
  const cwdOk = p["cwd"] === ctx.cwd;
  if (type === "session_meta") {
    s.meta = true;
    return p["id"] === session && cwdOk;
  }
  if (type === "turn_context") {
    s.model = text(p, "model") ?? s.fallback;
    s.turn ||= line.fresh && line.inWindow;
    return !line.fresh || cwdOk;
  }
  const info = p["info"];
  return type !== "event_msg" || p["type"] !== "token_count" || !isRec(info)
    ? true
    : codexAdvance(s, info, line);
}

function codexRows(
  lines: readonly Line[],
  session: string,
  ctx: IntervalContext,
  fallback: string | undefined,
): Rows {
  const s: CodexState = {
    fallback,
    model: fallback,
    base: undefined,
    turn: false,
    meta: false,
    sums: new Map(),
  };
  for (const line of lines) if (!codexLine(s, line, session, ctx)) return CONFLICT;
  if (!s.meta) return CONFLICT;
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
  if (lines === CONFLICT) return undefined;
  const rows =
    layout === "claude-project"
      ? claudeRows(lines, session, ctx)
      : codexRows(lines, session, ctx, model);
  return rows === CONFLICT || rows.length === 0 ? undefined : rows;
}

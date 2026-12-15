import type { ConversationItem } from "../conversation.js";
import { parseIsoUtc } from "../iso.js";

export interface ClaudeUsage {
  readonly input: number;
  readonly output: number;
  readonly cacheRead?: number | undefined;
  readonly cacheWrite?: number | undefined;
  readonly cacheWrite1h?: number | undefined;
  readonly thought?: number | undefined;
}
export interface ClaudeMessage {
  readonly model: string | undefined;
  readonly usage: ClaudeUsage;
}
export interface ClaudeInterval {
  readonly afterMs: number;
  readonly throughMs: number;
  readonly priorLines: number;
  readonly cwd: string;
}

type Rec = Readonly<Record<string, unknown>>;
const isRec = (v: unknown): v is Rec => typeof v === "object" && v !== null && !Array.isArray(v);
const isCount = (v: unknown): v is number =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const SAFE_SESSION = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
const MAX_DIR = 200;
type Checked<T> = T | null;

export function claudeProjectDir(cwd: string): string {
  const dir = cwd.replace(/[^A-Za-z0-9]/g, "-");
  if (dir.length <= MAX_DIR) return dir;
  let h = 0;
  for (let i = 0; i < cwd.length; i++) h = (Math.imul(h, 31) + cwd.charCodeAt(i)) | 0;
  return `${dir.slice(0, MAX_DIR)}-${Math.abs(h).toString(36)}`;
}

export const claudeSessionPath = (root: string, session: string, cwd: string): string | undefined =>
  SAFE_SESSION.test(session)
    ? `${root.replace(/\/+$/, "")}/projects/${claudeProjectDir(cwd)}/${session}.jsonl`
    : undefined;

function optional<T>(o: Rec, k: string, ok: (v: unknown) => v is T): Checked<T | undefined> {
  if (!Object.hasOwn(o, k)) return undefined;
  return ok(o[k]) ? o[k] : null;
}

const allValid = <T>(vs: readonly Checked<T>[]): vs is readonly T[] => vs.every((v) => v !== null);
const detail = (u: Rec, k: string) => (u[k] === null ? undefined : optional(u, k, isRec));

function decodeUsage(u: unknown): ClaudeUsage | undefined {
  if (!isRec(u) || !isCount(u["input_tokens"]) || !isCount(u["output_tokens"])) return undefined;
  const [ttl, details] = [detail(u, "cache_creation"), detail(u, "output_tokens_details")];
  if (ttl === null || details === null) return undefined;
  const counts = [
    optional(u, "cache_read_input_tokens", isCount),
    optional(u, "cache_creation_input_tokens", isCount),
    ttl && optional(ttl, "ephemeral_5m_input_tokens", isCount),
    ttl && optional(ttl, "ephemeral_1h_input_tokens", isCount),
    details && optional(details, "thinking_tokens", isCount),
  ];
  if (!allValid(counts)) return undefined;
  const [read, stated, w5m = 0, w1h, thought] = counts;
  const ttlSum = w5m + (w1h ?? 0);
  const writes = stated ?? (ttl ? ttlSum : undefined);
  const output = u["output_tokens"];
  if (!Number.isSafeInteger(ttlSum) || ttlSum > (writes ?? 0) || (thought ?? 0) > output)
    return undefined;
  const input = u["input_tokens"];
  return { input, output, cacheRead: read, cacheWrite: writes, cacheWrite1h: w1h, thought };
}

const SYNTHETIC = "<synthetic>";
const isZero = (u: ClaudeUsage | undefined) =>
  u !== undefined && Object.values(u).every((n) => (n ?? 0) === 0);

interface Line {
  readonly rec: Rec;
  readonly repeat: boolean;
}

function records(text: string): Line[] | undefined {
  const lines = text.split("\n");
  if (lines.at(-1) === "") lines.pop();
  const [out, seen]: [Line[], Set<string>] = [[], new Set()];
  for (const raw of lines) {
    const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
    if (line.trim() === "") return undefined;
    let rec: unknown;
    try {
      rec = JSON.parse(line);
    } catch {
      return undefined;
    }
    if (!isRec(rec)) return undefined;
    out.push({ rec, repeat: seen.has(line) });
    seen.add(line);
  }
  return out;
}

interface Assistant {
  readonly primary: string | undefined;
  readonly uuid: string | undefined;
  readonly at: number;
  readonly model: string | undefined;
  readonly usage: ClaudeUsage | undefined;
  readonly history: boolean;
  readonly repeat: boolean;
}

const idText = (v: unknown): Checked<string | undefined> =>
  v === undefined ? undefined : typeof v !== "string" ? null : v.trim() ? v : undefined;

function assistant(rec: Rec, flags: Pick<Assistant, "history" | "repeat">): Assistant | undefined {
  const msg = rec["message"];
  const stamp = rec["timestamp"];
  const at = typeof stamp === "string" ? parseIsoUtc(stamp) : undefined;
  if (!isRec(msg) || at === undefined) return undefined;
  const [primary, uuid] = [idText(msg["id"]), idText(rec["uuid"])];
  const model = optional(msg, "model", (v): v is string => typeof v === "string" && !!v.trim());
  if (primary === null || uuid === null || model === null) return undefined;
  if (primary === undefined && uuid === undefined) return undefined;
  if (!Object.hasOwn(msg, "usage")) return { primary, uuid, at, model, usage: undefined, ...flags };
  const usage = decodeUsage(msg["usage"]);
  return usage && { primary, uuid, at, model, usage, ...flags };
}

function assistants(text: string, session: string, iv: ClaudeInterval): Assistant[] | undefined {
  const recs = records(text);
  if (recs === undefined) return undefined;
  const out: Assistant[] = [];
  for (const [i, { rec, repeat }] of recs.entries()) {
    if (Object.hasOwn(rec, "sessionId") && rec["sessionId"] !== session) return undefined;
    if (Object.hasOwn(rec, "cwd") && rec["cwd"] !== iv.cwd) return undefined;
    if (rec["type"] !== "assistant") continue;
    const a = assistant(rec, { history: i < iv.priorLines, repeat });
    if (a === undefined) return undefined;
    out.push(a);
  }
  return out;
}

function identities(rows: readonly Pick<Assistant, "primary" | "uuid">[]): string[] | undefined {
  const alias = new Map<string, string>();
  for (const { primary, uuid } of rows) {
    if (primary === undefined || uuid === undefined) continue;
    if ((alias.get(uuid) ?? primary) !== primary) return undefined;
    alias.set(uuid, primary);
  }
  const resolved = (a: Pick<Assistant, "primary" | "uuid">) => {
    const p = a.primary ?? (a.uuid === undefined ? undefined : alias.get(a.uuid));
    return p === undefined ? `u:${a.uuid ?? ""}` : `m:${p}`;
  };
  return rows.map(resolved);
}

export function claudeIntervalMessages(
  text: string,
  session: string,
  iv: ClaudeInterval,
): readonly ClaudeMessage[] | undefined {
  const rows = assistants(text, session, iv);
  const ids = rows && identities(rows);
  if (!rows || !ids) return undefined;
  const [models, suppressed, last, priced] = [
    new Map<string, string>(),
    new Set<string>(),
    new Map<string, ClaudeUsage>(),
    new Map<string, string>(),
  ];
  for (const [k, a] of rows.entries()) {
    const id = ids[k] ?? "";
    const known = models.get(id);
    if (a.model !== undefined && known !== undefined && known !== a.model) return undefined;
    if (a.model !== undefined) models.set(id, a.model);
    if (a.history || a.at < iv.afterMs) suppressed.add(id);
  }
  for (const [k, a] of rows.entries()) {
    const id = ids[k] ?? "";
    const synthetic = models.get(id) === SYNTHETIC;
    if (synthetic && !isZero(a.usage)) return undefined;
    if (synthetic || suppressed.has(id) || a.repeat || a.at > iv.throughMs) continue;
    if (a.model !== undefined) priced.set(id, a.model);
    if (a.usage !== undefined) last.set(id, a.usage);
  }
  const out = [...last].map(([id, usage]) => ({ model: priced.get(id), usage }));
  return out.length > 0 ? out : undefined;
}

type Role = ConversationItem["role"];
interface Visible {
  readonly line: number;
  readonly role: Role;
  readonly primary: string | undefined;
  readonly uuid: string | undefined;
  readonly indexed: boolean;
  readonly blocks: readonly (readonly [number, string])[];
}
const HIDDEN = ["isSidechain", "isMeta", "isCompactSummary", "isVisibleInTranscriptOnly"];

function textBlocks(content: unknown, first: number): Checked<(readonly [number, string])[]> {
  if (typeof content === "string") return content ? [[first, content]] : [];
  if (!Array.isArray(content)) return null;
  const out: (readonly [number, string])[] = [];
  for (const [j, b] of content.entries()) {
    if (!isRec(b) || b["type"] !== "text") continue;
    if (typeof b["text"] !== "string") return null;
    if (b["text"]) out.push([first + j, b["text"]]);
  }
  return out;
}

function visible(rec: Rec, line: number): Checked<Visible | undefined> {
  const [role, msg] = [rec["type"], rec["message"]];
  if (role !== "user" && role !== "assistant") return undefined;
  if (!isRec(msg) || msg["role"] !== role) return null;
  const [primary, uuid] = [
    role === "assistant" ? idText(msg["id"]) : undefined,
    idText(rec["uuid"]),
  ];
  const index = optional(rec, "apiBlockIndex", isCount);
  if (primary === null || uuid === null || index === null) return null;
  if (HIDDEN.some((k) => rec[k] === true) || msg["model"] === SYNTHETIC) return undefined;
  const blocks = textBlocks(msg["content"], index ?? 0);
  if (blocks === null || (blocks.length > 0 && uuid === undefined && primary === undefined))
    return null;
  return { line, role, primary, uuid, indexed: index !== undefined, blocks };
}

export interface ClaudeItemMeta {
  readonly order: number;
  readonly hash: string;
  readonly owner: string;
}
export interface ClaudeChangeChunk {
  readonly index: number;
  readonly id: string;
  readonly order: number;
  readonly revision: number;
  readonly role: ConversationItem["role"];
  readonly text: string;
  readonly complete: boolean;
}
export type ClaudeReducerInput =
  | {
      readonly phase: "stage";
      readonly stageId: string;
      readonly line: number;
      readonly reset: boolean;
      readonly final: boolean;
    }
  | { readonly phase: "keys"; readonly line: number }
  | {
      readonly phase: "items";
      readonly stageId?: string | undefined;
      readonly line: number;
      readonly seen: readonly string[];
      readonly aliases: Readonly<Record<string, string>>;
    }
  | {
      readonly phase: "reduce";
      readonly stageId?: string | undefined;
      readonly hashCap?: number | undefined;
      readonly line: number;
      readonly nextOrder: number;
      readonly seen: readonly string[];
      readonly aliases: Readonly<Record<string, string>>;
      readonly items: Readonly<Record<string, ClaudeItemMeta>>;
    }
  | {
      readonly phase: "pull";
      readonly stageId: string;
      readonly line: number;
      readonly maxBytes: number;
    };
export interface ClaudeKeysResult {
  readonly lines: number;
  readonly hasVisible: boolean;
  readonly replayKeys: readonly string[];
  readonly aliasKeys: readonly string[];
}
export type ClaudeReducerOutput =
  | {
      readonly phase: "stage";
      readonly accepted: true;
      readonly hashedBytes: number;
      readonly keys?: ClaudeKeysResult | undefined;
    }
  | ({ readonly phase: "keys" } & ClaudeKeysResult)
  | {
      readonly phase: "items";
      readonly itemKeys: readonly string[];
    }
  | {
      readonly phase: "reduce";
      readonly done: false;
      readonly hashedBytes: number;
    }
  | {
      readonly phase: "reduce";
      readonly done?: true | undefined;
      readonly hashedBytes?: number | undefined;
      readonly line: number;
      readonly nextOrder: number;
      readonly seenDelta: readonly string[];
      readonly aliasDelta: Readonly<Record<string, string>>;
      readonly itemDelta: Readonly<Record<string, ClaudeItemMeta>>;
      readonly changes: readonly ConversationItem[];
      readonly changeCount?: number | undefined;
    }
  | {
      readonly phase: "pull";
      readonly done: boolean;
      readonly chunks: readonly ClaudeChangeChunk[];
    };

const hex32 = (n: number) => (n >>> 0).toString(16).padStart(8, "0");

interface DigestState {
  h1: number;
  h2: number;
  h3: number;
  h4: number;
  len: number;
}

const newDigest = (): DigestState => ({
  h1: 0x811c9dc5,
  h2: 0x9e3779b1,
  h3: 0x85ebca77,
  h4: 0xc2b2ae3d,
  len: 0,
});

const updateDigest = (d: DigestState, s: string, start = 0, end = s.length): number => {
  let { h1, h2, h3, h4, len } = d;
  for (let idx = start; idx < end; idx += 1) {
    const c = s.charCodeAt(idx);
    const i = len;
    h1 = Math.imul(h1 ^ c, 0x01000193);
    h2 = Math.imul(h2 ^ (c + i), 0x85ebca6b);
    h3 = Math.imul(h3 ^ (c ^ (i << 5)), 0xc2b2ae35);
    h4 = Math.imul((h4 + c) ^ (h1 >>> 13), 0x27d4eb2d);
    len += 1;
  }
  d.h1 = h1;
  d.h2 = h2;
  d.h3 = h3;
  d.h4 = h4;
  d.len = len;
  return end - start;
};

const finishDigest = (d: DigestState): string =>
  `${d.len.toString(16)}:${hex32(d.h1)}${hex32(d.h2)}${hex32(d.h3)}${hex32(d.h4)}`;

const digestHex = (s: string): string => {
  const d = newDigest();
  updateDigest(d, s);
  return finishDigest(d);
};

interface ParsedRow extends Visible {
  readonly replayKey: string | undefined;
}

interface RawStagedLine {
  readonly text: string;
  readonly replayKey: string;
}

interface StagedChunk {
  readonly session: string;
  readonly cwd: string;
  readonly line: number;
  totalChars: number;
  curLine: string;
  curDigest: DigestState;
  pendingCr: boolean;
  rawLines: RawStagedLine[];
  parsed: ParsedRow[] | undefined;
  lineCount: number;
  hashRow: number;
  hashBlock: number;
  hashPos: number;
  bodyDigest: DigestState;
  bodyHashes: Map<string, string>;
  pendingChanges: ConversationItem[] | undefined;
  pullIndex: number;
  pullPos: number;
}

const MAX_STAGED = 32;
const MAX_STAGED_CHARS = 1_048_576;
const STAGED_CHUNKS = new Map<string, StagedChunk>();

const jsonCharBytes = (c: number, hasPair: boolean): number => {
  if (hasPair) return 4;
  if (
    c === 0x22 ||
    c === 0x5c ||
    c === 0x08 ||
    c === 0x0c ||
    c === 0x0a ||
    c === 0x0d ||
    c === 0x09
  )
    return 2;
  if (c < 0x20) return 6;
  if (c <= 0x7f) return 1;
  if (c <= 0x7ff) return 2;
  return 3;
};

const sliceJsonBounded = (
  text: string,
  start: number,
  budget: number,
): { end: number; used: number } => {
  let pos = start;
  let used = 0;
  while (pos < text.length) {
    const c = text.charCodeAt(pos);
    const hasPair =
      c >= 0xd800 &&
      c <= 0xdbff &&
      pos + 1 < text.length &&
      text.charCodeAt(pos + 1) >= 0xdc00 &&
      text.charCodeAt(pos + 1) <= 0xdfff;
    const step = hasPair ? 2 : 1;
    const cost = jsonCharBytes(c, hasPair);
    if (used + cost > budget) break;
    used += cost;
    pos += step;
  }
  return { end: pos, used };
};

const feedStagedFragment = (st: StagedChunk, fragment: string): number | undefined => {
  if (st.totalChars + fragment.length > MAX_STAGED_CHARS) return undefined;
  st.totalChars += fragment.length;
  let hashed = 0;
  let segStart = 0;
  for (let i = 0; i < fragment.length; i += 1) {
    const ch = fragment.charCodeAt(i);
    if (ch === 0x0a) {
      if (i > segStart) {
        const piece = fragment.slice(segStart, i);
        st.curLine += piece;
        hashed += updateDigest(st.curDigest, piece);
      }
      st.pendingCr = false;
      st.rawLines.push({ text: st.curLine, replayKey: finishDigest(st.curDigest) });
      st.curLine = "";
      st.curDigest = newDigest();
      segStart = i + 1;
      continue;
    }
    if (st.pendingCr) {
      st.curLine += "\r";
      hashed += updateDigest(st.curDigest, "\r");
      st.pendingCr = false;
    }
    if (ch === 0x0d) {
      if (i > segStart) {
        const piece = fragment.slice(segStart, i);
        st.curLine += piece;
        hashed += updateDigest(st.curDigest, piece);
      }
      st.pendingCr = true;
      segStart = i + 1;
    }
  }
  if (fragment.length > segStart) {
    const piece = fragment.slice(segStart);
    st.curLine += piece;
    hashed += updateDigest(st.curDigest, piece);
  }
  return hashed;
};

const parseOneLine = (
  line: string,
  replayKey: string,
  session: string,
  cwd: string,
  lineNo: number,
): Checked<ParsedRow | undefined> => {
  if (line.trim() === "") return null;
  let rec: unknown;
  try {
    rec = JSON.parse(line);
  } catch {
    return null;
  }
  if (!isRec(rec)) return null;
  if (Object.hasOwn(rec, "sessionId") && rec["sessionId"] !== session) return null;
  if (Object.hasOwn(rec, "cwd") && rec["cwd"] !== cwd) return null;
  const row = visible(rec, lineNo);
  if (row === null) return null;
  if (!row) return undefined;
  return { ...row, replayKey: row.blocks.length > 0 ? replayKey : undefined };
};

const extractKeys = (rows: readonly ParsedRow[], count: number): ClaudeKeysResult => {
  const replayKeys = new Set<string>();
  const aliasKeys = new Set<string>();
  let hasVisible = false;
  for (const r of rows) {
    if (r.blocks.length > 0) {
      hasVisible = true;
      if (r.replayKey !== undefined) replayKeys.add(r.replayKey);
    }
    if (r.role !== "assistant") continue;
    if (r.blocks.length === 0) {
      if (r.uuid !== undefined && r.primary !== undefined) {
        aliasKeys.add(`u:${r.uuid}`);
        aliasKeys.add(`um:${r.uuid}`);
        aliasKeys.add(`m:${r.primary}`);
      }
      continue;
    }
    if (r.uuid !== undefined) {
      aliasKeys.add(`u:${r.uuid}`);
      aliasKeys.add(`um:${r.uuid}`);
    }
    if (r.primary !== undefined) aliasKeys.add(`m:${r.primary}`);
  }
  return {
    lines: count,
    hasVisible,
    replayKeys: [...replayKeys],
    aliasKeys: [...aliasKeys],
  };
};

const handleStagePhase = (
  text: string,
  session: string,
  cwd: string,
  input: Extract<ClaudeReducerInput, { readonly phase: "stage" }>,
): ClaudeReducerOutput | undefined => {
  let st: StagedChunk | undefined;
  if (input.reset) {
    STAGED_CHUNKS.delete(input.stageId);
    while (STAGED_CHUNKS.size >= MAX_STAGED) {
      const oldest = STAGED_CHUNKS.keys().next().value;
      if (oldest === undefined) break;
      STAGED_CHUNKS.delete(oldest);
    }
    st = {
      session,
      cwd,
      line: input.line,
      totalChars: 0,
      curLine: "",
      curDigest: newDigest(),
      pendingCr: false,
      rawLines: [],
      parsed: undefined,
      lineCount: 0,
      hashRow: 0,
      hashBlock: 0,
      hashPos: 0,
      bodyDigest: newDigest(),
      bodyHashes: new Map(),
      pendingChanges: undefined,
      pullIndex: 0,
      pullPos: 0,
    };
    STAGED_CHUNKS.set(input.stageId, st);
  } else {
    st = STAGED_CHUNKS.get(input.stageId);
    if (!st || st.session !== session || st.cwd !== cwd || st.line !== input.line || st.parsed) {
      STAGED_CHUNKS.delete(input.stageId);
      return undefined;
    }
  }
  const hashed = feedStagedFragment(st, text);
  if (hashed === undefined) {
    STAGED_CHUNKS.delete(input.stageId);
    return undefined;
  }
  let totalHashed = hashed;
  if (!input.final) return { phase: "stage", accepted: true, hashedBytes: totalHashed };
  if (st.pendingCr) {
    st.curLine += "\r";
    totalHashed += updateDigest(st.curDigest, "\r");
    st.pendingCr = false;
  }
  if (st.curLine.length > 0) {
    st.rawLines.push({ text: st.curLine, replayKey: finishDigest(st.curDigest) });
    st.curLine = "";
  }
  const rows: ParsedRow[] = [];
  for (const [idx, raw] of st.rawLines.entries()) {
    const parsed = parseOneLine(raw.text, raw.replayKey, session, cwd, st.line + idx);
    if (parsed === null) {
      STAGED_CHUNKS.delete(input.stageId);
      return undefined;
    }
    if (parsed) rows.push(parsed);
  }
  st.lineCount = st.rawLines.length;
  st.rawLines = [];
  st.parsed = rows;
  const keys = extractKeys(rows, st.lineCount);
  if (!keys.hasVisible && keys.aliasKeys.length === 0) STAGED_CHUNKS.delete(input.stageId);
  return { phase: "stage", accepted: true, hashedBytes: totalHashed, keys };
};

const stepStagedBodyHashes = (
  st: StagedChunk,
  rows: readonly ParsedRow[],
  seenInput: readonly string[],
  hashCap: number,
): { done: boolean; hashed: number } => {
  const seen = new Set(seenInput);
  for (let i = 0; i < st.hashRow && i < rows.length; i += 1) {
    const prev = rows[i];
    if (prev?.replayKey !== undefined) seen.add(prev.replayKey);
  }
  let rem = Math.max(0, hashCap);
  let hashed = 0;
  while (st.hashRow < rows.length) {
    const r = rows[st.hashRow];
    if (!r) break;
    if (r.replayKey !== undefined && seen.has(r.replayKey)) {
      st.hashRow += 1;
      st.hashBlock = 0;
      st.hashPos = 0;
      st.bodyDigest = newDigest();
      continue;
    }
    if (st.hashBlock >= r.blocks.length) {
      if (r.replayKey !== undefined) seen.add(r.replayKey);
      st.hashRow += 1;
      st.hashBlock = 0;
      st.hashPos = 0;
      st.bodyDigest = newDigest();
      continue;
    }
    const blk = r.blocks[st.hashBlock];
    if (!blk) break;
    const body = blk[1];
    const key = `${st.hashRow}:${st.hashBlock}`;
    if (!st.bodyHashes.has(key)) {
      if (rem === 0) return { done: false, hashed };
      const take = Math.min(rem, body.length - st.hashPos);
      if (take > 0) {
        const done = updateDigest(st.bodyDigest, body, st.hashPos, st.hashPos + take);
        st.hashPos += done;
        hashed += done;
        rem -= done;
      }
      if (st.hashPos < body.length) return { done: false, hashed };
      st.bodyHashes.set(key, finishDigest(st.bodyDigest));
      st.bodyDigest = newDigest();
      st.hashPos = 0;
    }
    st.hashBlock += 1;
  }
  return { done: true, hashed };
};

const handlePullPhase = (
  session: string,
  cwd: string,
  input: Extract<ClaudeReducerInput, { readonly phase: "pull" }>,
): ClaudeReducerOutput | undefined => {
  const st = STAGED_CHUNKS.get(input.stageId);
  if (
    !st ||
    st.session !== session ||
    st.cwd !== cwd ||
    st.line !== input.line ||
    !st.pendingChanges
  ) {
    STAGED_CHUNKS.delete(input.stageId);
    return undefined;
  }
  const chunks: ClaudeChangeChunk[] = [];
  let rem = Math.max(256, input.maxBytes) - 64;
  while (st.pullIndex < st.pendingChanges.length && rem > 160) {
    const item = st.pendingChanges[st.pullIndex];
    if (!item) break;
    const overhead = 112 + JSON.stringify(item.id).length + item.role.length;
    if (overhead >= rem) break;
    const room = rem - overhead;
    const { end, used } = sliceJsonBounded(item.text, st.pullPos, room);
    if (end === st.pullPos && st.pullPos < item.text.length) break;
    const complete = end >= item.text.length;
    chunks.push({
      index: st.pullIndex,
      id: item.id,
      order: item.order,
      revision: item.revision,
      role: item.role,
      text: item.text.slice(st.pullPos, end),
      complete,
    });
    rem -= overhead + used;
    if (complete) {
      st.pullIndex += 1;
      st.pullPos = 0;
    } else {
      st.pullPos = end;
      break;
    }
  }
  const done = st.pullIndex >= st.pendingChanges.length;
  if (done) STAGED_CHUNKS.delete(input.stageId);
  return { phase: "pull", done, chunks };
};

function parseChunkRows(
  text: string,
  session: string,
  cwd: string,
  baseLine: number,
): { readonly rows: ParsedRow[]; readonly count: number } | undefined {
  const lines = text.split("\n");
  if (lines.at(-1) === "") lines.pop();
  const rows: ParsedRow[] = [];
  for (const [idx, raw] of lines.entries()) {
    const line = raw.endsWith("\r") ? raw.slice(0, -1) : raw;
    if (line.trim() === "") return undefined;
    let rec: unknown;
    try {
      rec = JSON.parse(line);
    } catch {
      return undefined;
    }
    if (!isRec(rec)) return undefined;
    if (Object.hasOwn(rec, "sessionId") && rec["sessionId"] !== session) return undefined;
    if (Object.hasOwn(rec, "cwd") && rec["cwd"] !== cwd) return undefined;
    const row = visible(rec, baseLine + idx);
    if (row === null) return undefined;
    if (!row) continue;
    const replayKey = row.blocks.length > 0 ? digestHex(line) : undefined;
    rows.push({ ...row, replayKey });
  }
  return { rows, count: lines.length };
}

function resolveRowAnchor(
  r: Visible,
  aliases: Map<string, string>,
  aliasDelta?: Record<string, string>,
): string | undefined {
  if (r.role !== "assistant") return `u:${r.uuid ?? ""}`;
  const setAlias = (k: string, v: string) => {
    if (aliases.get(k) !== v) {
      aliases.set(k, v);
      if (aliasDelta) aliasDelta[k] = v;
    }
  };
  const ua = r.uuid === undefined ? undefined : aliases.get(`u:${r.uuid}`);
  const um = r.uuid === undefined ? undefined : aliases.get(`um:${r.uuid}`);
  const ma = r.primary === undefined ? undefined : aliases.get(`m:${r.primary}`);
  if (r.primary !== undefined && um !== undefined && um !== r.primary) return undefined;
  if (ua !== undefined && ma !== undefined && ua !== ma) return undefined;
  if (r.blocks.length === 0) {
    if (r.uuid !== undefined && r.primary !== undefined) {
      const anchor = ua ?? ma ?? `m:${r.primary}`;
      setAlias(`u:${r.uuid}`, anchor);
      setAlias(`m:${r.primary}`, anchor);
      setAlias(`um:${r.uuid}`, r.primary);
    }
    return "";
  }
  const anchor = ua ?? ma ?? (r.primary !== undefined ? `m:${r.primary}` : `u:${r.uuid ?? ""}`);
  if (r.uuid !== undefined) setAlias(`u:${r.uuid}`, anchor);
  if (r.primary !== undefined) setAlias(`m:${r.primary}`, anchor);
  if (r.uuid !== undefined && r.primary !== undefined) setAlias(`um:${r.uuid}`, r.primary);
  return anchor;
}

export function claudeConversationReducer(
  text: string,
  session: string,
  cwd: string,
  input: ClaudeReducerInput,
): ClaudeReducerOutput | undefined {
  if (input.phase === "stage") return handleStagePhase(text, session, cwd, input);
  if (input.phase === "pull") return handlePullPhase(session, cwd, input);
  const stageId = input.phase === "keys" ? undefined : input.stageId;
  let staged: StagedChunk | undefined;
  let rows: ParsedRow[];
  let count: number;
  if (stageId !== undefined) {
    staged = STAGED_CHUNKS.get(stageId);
    if (
      !staged ||
      staged.session !== session ||
      staged.cwd !== cwd ||
      staged.line !== input.line ||
      !staged.parsed
    ) {
      STAGED_CHUNKS.delete(stageId);
      return undefined;
    }
    rows = staged.parsed;
    count = staged.lineCount;
  } else {
    const parsed = parseChunkRows(text, session, cwd, input.line);
    if (!parsed) return undefined;
    rows = parsed.rows;
    count = parsed.count;
  }
  if (input.phase === "keys") {
    return { phase: "keys", ...extractKeys(rows, count) };
  }
  const seen = new Set(input.seen);
  const aliases = new Map(Object.entries(input.aliases));
  if (input.phase === "items") {
    const itemKeys = new Set<string>();
    for (const r of rows) {
      if (r.replayKey !== undefined) {
        if (seen.has(r.replayKey)) continue;
        seen.add(r.replayKey);
      }
      const native = resolveRowAnchor(r, aliases);
      if (native === undefined) {
        if (stageId !== undefined) STAGED_CHUNKS.delete(stageId);
        return undefined;
      }
      for (const [slot] of r.blocks) itemKeys.add(`${r.role}:${native}:${slot}`);
    }
    return { phase: "items", itemKeys: [...itemKeys] };
  }
  let hashedBytes = 0;
  if (staged !== undefined && input.hashCap !== undefined) {
    const step = stepStagedBodyHashes(staged, rows, input.seen, input.hashCap);
    hashedBytes = step.hashed;
    if (!step.done) return { phase: "reduce", done: false, hashedBytes };
  }
  const items = new Map<string, ClaudeItemMeta>(Object.entries(input.items));
  const seenDelta: string[] = [];
  const aliasDelta: Record<string, string> = {};
  const itemDelta: Record<string, ClaudeItemMeta> = {};
  const changes: ConversationItem[] = [];
  let nextOrder = input.nextOrder;
  for (const [rowIdx, r] of rows.entries()) {
    if (r.replayKey !== undefined) {
      if (seen.has(r.replayKey)) continue;
      seen.add(r.replayKey);
      seenDelta.push(r.replayKey);
    }
    const native = resolveRowAnchor(r, aliases, aliasDelta);
    if (native === undefined) {
      if (stageId !== undefined) STAGED_CHUNKS.delete(stageId);
      return undefined;
    }
    for (const [blkIdx, [slot, body]] of r.blocks.entries()) {
      const id = `${r.role}:${native}:${slot}`;
      const was = items.get(id);
      if (was && was.owner !== (r.uuid ?? "") && !r.indexed) {
        if (stageId !== undefined) STAGED_CHUNKS.delete(stageId);
        return undefined;
      }
      const preHash = staged?.bodyHashes.get(`${rowIdx}:${blkIdx}`);
      const hash = preHash ?? digestHex(body);
      if (preHash === undefined) hashedBytes += body.length;
      if (was?.hash === hash) continue;
      const order = was ? was.order : nextOrder++;
      const next: ConversationItem = { id, order, revision: r.line, role: r.role, text: body };
      const nextMeta: ClaudeItemMeta = { order, hash, owner: r.uuid ?? "" };
      items.set(id, nextMeta);
      itemDelta[id] = nextMeta;
      changes.push(next);
    }
  }
  if (staged !== undefined && stageId !== undefined) {
    staged.parsed = undefined;
    staged.bodyHashes.clear();
    if (changes.length === 0) {
      STAGED_CHUNKS.delete(stageId);
    } else {
      staged.pendingChanges = changes;
    }
    return {
      phase: "reduce",
      done: true,
      hashedBytes,
      line: input.line + count,
      nextOrder,
      seenDelta,
      aliasDelta,
      itemDelta,
      changes: [],
      changeCount: changes.length,
    };
  }
  return {
    phase: "reduce",
    line: input.line + count,
    nextOrder,
    seenDelta,
    aliasDelta,
    itemDelta,
    changes,
  };
}

export function claudeConversationItems(
  text: string,
  session: string,
  cwd: string,
): readonly ConversationItem[] | undefined {
  const out = claudeConversationReducer(text, session, cwd, {
    phase: "reduce",
    line: 0,
    nextOrder: 0,
    seen: [],
    aliases: {},
    items: {},
  });
  if (!out || out.phase !== "reduce" || out.done === false) return undefined;
  const snapshot = new Map<string, ConversationItem>();
  for (const item of out.changes) snapshot.set(item.id, item);
  return [...snapshot.values()].toSorted((x, y) => x.order - y.order);
}

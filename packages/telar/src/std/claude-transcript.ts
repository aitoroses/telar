import type { ConversationItem } from "../conversation.js";
import { parseIsoUtc } from "../iso.js";
import {
  type ClaudeChangeChunk,
  type ClaudeItemMeta,
  type ClaudeKeysResult,
  type HashAllowance,
  MAX_CHUNK_KEYS,
  MAX_KEY_BYTES,
  MAX_STAGED_BYTES,
  type ParsedVisibleRow,
  type ReducedChangeRef,
  STAGED_CHUNKS,
  type StagedChunk,
  createStagedChunk,
  digestHex,
  dropStagedChunks,
  feedStagedFragment,
  finishDigest,
  handlePullPhase,
  hasLoneSurrogate,
  internStagedStr,
  notifyStageRetainedObserver,
  stepStagedBodyHashes,
  takeItemKeysPage,
  takeKeysPage,
  takeReduceDeltaPage,
  updateDigestBounded,
  utf8ByteLen,
} from "./claude-transcript-stage.js";

export type { ClaudeChangeChunk, ClaudeItemMeta, ClaudeKeysResult };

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

const idText = (v: unknown): Checked<string | undefined> => {
  if (v === undefined) return undefined;
  if (typeof v !== "string" || hasLoneSurrogate(v)) return null;
  return v.trim() ? v : undefined;
};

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
  if (typeof content === "string") {
    if (hasLoneSurrogate(content)) return null;
    return content ? [[first, content]] : [];
  }
  if (!Array.isArray(content)) return null;
  const out: (readonly [number, string])[] = [];
  for (const [j, b] of content.entries()) {
    if (!isRec(b) || b["type"] !== "text") continue;
    if (typeof b["text"] !== "string" || hasLoneSurrogate(b["text"])) return null;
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

export type ClaudeReducerInput =
  | {
      readonly phase: "stage";
      readonly stageId: string;
      readonly line: number;
      readonly reset: boolean;
      readonly final: boolean;
      readonly hashCap?: number | undefined;
      readonly maxBytes?: number | undefined;
    }
  | {
      readonly phase: "keys";
      readonly stageId?: string | undefined;
      readonly line: number;
      readonly maxBytes?: number | undefined;
    }
  | {
      readonly phase: "items";
      readonly stageId?: string | undefined;
      readonly line: number;
      readonly seen: readonly string[];
      readonly aliases: Readonly<Record<string, string>>;
      readonly moreInputs?: boolean | undefined;
      readonly maxBytes?: number | undefined;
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
      readonly moreInputs?: boolean | undefined;
      readonly maxBytes?: number | undefined;
    }
  | {
      readonly phase: "pull";
      readonly stageId: string;
      readonly line: number;
      readonly maxBytes: number;
    }
  | {
      readonly phase: "drop";
      readonly stageIds: readonly string[];
      readonly line: number;
    };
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
      readonly done?: boolean | undefined;
    }
  | {
      readonly phase: "reduce";
      readonly done: false;
      readonly hashedBytes: number;
      readonly seenDelta?: readonly string[] | undefined;
      readonly aliasDelta?: Readonly<Record<string, string>> | undefined;
      readonly itemDelta?: Readonly<Record<string, ClaudeItemMeta>> | undefined;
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
    }
  | {
      readonly phase: "drop";
      readonly dropped: number;
      readonly confirmed?: readonly string[] | undefined;
    };

const parseOneLine = (
  line: string,
  replayKey: string,
  session: string,
  cwd: string,
  lineNo: number,
): Checked<ParsedVisibleRow | undefined> => {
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

const extractKeys = (rows: readonly ParsedVisibleRow[], count: number): ClaudeKeysResult => {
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
    st = createStagedChunk(input.stageId, session, cwd, input.line);
    if (!st) return undefined;
  } else {
    st = STAGED_CHUNKS.get(input.stageId);
    if (!st || st.session !== session || st.cwd !== cwd || st.line !== input.line || st.parsed) {
      STAGED_CHUNKS.delete(input.stageId);
      return undefined;
    }
  }
  const hashed = feedStagedFragment(st, text, input.hashCap);
  if (hashed === undefined) {
    STAGED_CHUNKS.delete(input.stageId);
    return undefined;
  }
  let totalHashed = hashed;
  if (!input.final) return { phase: "stage", accepted: true, hashedBytes: totalHashed };
  if (st.pendingCr) {
    const crAllow: HashAllowance = {
      remaining:
        input.hashCap === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, input.hashCap - hashed),
      used: 0,
    };
    const crBytes = updateDigestBounded(st.curDigest, "\r", 0, 1, crAllow);
    if (crBytes === undefined) {
      STAGED_CHUNKS.delete(input.stageId);
      return undefined;
    }
    st.curLine += "\r";
    totalHashed += crBytes;
    st.pendingCr = false;
  }
  if (st.curLine.length > 0) {
    st.rawLines.push({ text: st.curLine, replayKey: finishDigest(st.curDigest) });
    st.curLine = "";
  }
  const rows: ParsedVisibleRow[] = [];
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
  const fullKeys = extractKeys(rows, st.lineCount);
  st.hasVisible = fullKeys.hasVisible;
  st.hasAliases = fullKeys.aliasKeys.length > 0;
  st.keysReplay = [...fullKeys.replayKeys];
  st.keysAlias = [...fullKeys.aliasKeys];
  st.keysReplayPos = 0;
  st.keysAliasPos = 0;
  const keys = takeKeysPage(st, input.maxBytes);
  if (!keys) {
    STAGED_CHUNKS.delete(input.stageId);
    return undefined;
  }
  if (!st.hasVisible && !st.hasAliases && keys.done === true) STAGED_CHUNKS.delete(input.stageId);
  return { phase: "stage", accepted: true, hashedBytes: totalHashed, keys };
};

function parseChunkRows(
  text: string,
  session: string,
  cwd: string,
  baseLine: number,
): { readonly rows: ParsedVisibleRow[]; readonly count: number } | undefined {
  const lines = text.split("\n");
  if (lines.at(-1) === "") lines.pop();
  const rows: ParsedVisibleRow[] = [];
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

const collectItemAnchors = (
  rows: readonly ParsedVisibleRow[],
  seen: Set<string>,
  aliases: Map<string, string>,
): (string | undefined)[] | undefined => {
  const anchors: (string | undefined)[] = [];
  for (const r of rows) {
    if (r.replayKey !== undefined) {
      if (seen.has(r.replayKey)) {
        anchors.push(undefined);
        continue;
      }
      seen.add(r.replayKey);
    }
    const native = resolveRowAnchor(r, aliases);
    if (native === undefined) return undefined;
    anchors.push(native);
  }
  return anchors;
};

const collectItemKeys = (
  rows: readonly ParsedVisibleRow[],
  seen: Set<string>,
  aliases: Map<string, string>,
): string[] | undefined => {
  const anchors = collectItemAnchors(rows, seen, aliases);
  if (anchors === undefined) return undefined;
  const itemKeys = new Set<string>();
  for (const [idx, r] of rows.entries()) {
    const native = anchors[idx];
    if (native === undefined || native === "") continue;
    for (const [slot] of r.blocks) {
      const key = `${r.role}:${native}:${slot}`;
      if (utf8ByteLen(key) > MAX_KEY_BYTES || itemKeys.size >= MAX_CHUNK_KEYS) return undefined;
      itemKeys.add(key);
    }
  }
  return [...itemKeys];
};

const runStagedReduction = (
  staged: StagedChunk,
  rows: readonly ParsedVisibleRow[],
  seen: Set<string>,
  aliases: Map<string, string>,
  startNextOrder: number,
  bodyHashes: Map<string, string>,
):
  | {
      readonly nextOrder: number;
      readonly seenDelta: string[];
      readonly aliasDelta: Record<string, string>;
      readonly changes: ReducedChangeRef[];
    }
  | undefined => {
  const seenDelta: string[] = [];
  const aliasDelta: Record<string, string> = {};
  const changes: ReducedChangeRef[] = [];
  const items = new Map(staged.inItems);
  let nextOrder = startNextOrder;
  for (const [rowIdx, r] of rows.entries()) {
    if (r.replayKey !== undefined) {
      if (seen.has(r.replayKey)) continue;
      seen.add(r.replayKey);
      seenDelta.push(r.replayKey);
    }
    const native = resolveRowAnchor(r, aliases, aliasDelta);
    if (native === undefined) return undefined;
    if (r.blocks.length === 0) continue;
    const anchorIdx = internStagedStr(staged, native);
    const ownerId = internStagedStr(staged, r.uuid ?? "");
    if (anchorIdx === undefined || ownerId === undefined) return undefined;
    for (const [blkIdx, [slot, body]] of r.blocks.entries()) {
      const id = `${r.role}:${native}:${slot}`;
      if (utf8ByteLen(id) > MAX_KEY_BYTES) return undefined;
      const compactKey = `${r.role}:${anchorIdx}:${slot}`;
      const was = items.get(compactKey);
      if (was && was.ownerId !== ownerId && !r.indexed) return undefined;
      const hash = bodyHashes.get(`${rowIdx}:${blkIdx}`);
      if (hash === undefined) return undefined;
      if (was?.hash === hash) continue;
      const order = was ? was.order : nextOrder++;
      items.set(compactKey, { order, hash, ownerId });
      changes.push({
        anchorIdx,
        role: r.role,
        slot,
        order,
        revision: r.line,
        hash,
        ownerId,
        text: body,
      });
    }
  }
  return { nextOrder, seenDelta, aliasDelta, changes };
};

const addStagedSeenAndAliases = (
  staged: StagedChunk,
  seen: readonly string[],
  aliases: Readonly<Record<string, string>>,
): boolean => {
  for (const k of seen) {
    if (utf8ByteLen(k) > MAX_KEY_BYTES) return false;
    if (!staged.inSeen.has(k)) {
      if (staged.inSeen.size >= MAX_CHUNK_KEYS) return false;
      staged.retainedInputBytes += utf8ByteLen(k);
      if (staged.retainedInputBytes > MAX_STAGED_BYTES) return false;
      staged.inSeen.add(k);
    }
  }
  for (const [k, v] of Object.entries(aliases)) {
    const kb = utf8ByteLen(k);
    const vb = utf8ByteLen(v);
    if (kb > MAX_KEY_BYTES || vb > MAX_KEY_BYTES) return false;
    if (!staged.inAliases.has(k)) {
      if (staged.inAliases.size >= MAX_CHUNK_KEYS) return false;
      staged.retainedInputBytes += kb + vb;
      if (staged.retainedInputBytes > MAX_STAGED_BYTES) return false;
    }
    staged.inAliases.set(k, v);
  }
  return true;
};

const addStagedItems = (
  staged: StagedChunk,
  items: Readonly<Record<string, ClaudeItemMeta>>,
): boolean => {
  for (const [k, v] of Object.entries(items)) {
    const kb = utf8ByteLen(k);
    const ob = utf8ByteLen(v.owner);
    if (kb > MAX_KEY_BYTES || ob > MAX_KEY_BYTES) return false;
    const first = k.indexOf(":");
    const last = k.lastIndexOf(":");
    if (first <= 0 || last <= first + 1 || last + 1 >= k.length) return false;
    const role = k.slice(0, first);
    const anchor = k.slice(first + 1, last);
    const slot = k.slice(last + 1);
    const anchorId = internStagedStr(staged, anchor);
    const ownerId = internStagedStr(staged, v.owner);
    if (anchorId === undefined || ownerId === undefined) return false;
    const compactKey = `${role}:${anchorId}:${slot}`;
    if (!staged.inItems.has(compactKey)) {
      if (staged.inItems.size >= MAX_CHUNK_KEYS) return false;
      staged.retainedInputBytes += compactKey.length + utf8ByteLen(v.hash) + 16;
      if (staged.retainedInputBytes > MAX_STAGED_BYTES) return false;
    }
    staged.inItems.set(compactKey, { order: v.order, hash: v.hash, ownerId });
  }
  return true;
};

const runReduction = (
  rows: readonly ParsedVisibleRow[],
  seen: Set<string>,
  aliases: Map<string, string>,
  items: Map<string, ClaudeItemMeta>,
  startNextOrder: number,
  bodyHashes?: Map<string, string>,
):
  | {
      readonly nextOrder: number;
      readonly seenDelta: string[];
      readonly aliasDelta: Record<string, string>;
      readonly itemDelta: Record<string, ClaudeItemMeta>;
      readonly changes: ConversationItem[];
      readonly extraHashed: number;
    }
  | undefined => {
  const seenDelta: string[] = [];
  const aliasDelta: Record<string, string> = {};
  const itemDelta: Record<string, ClaudeItemMeta> = {};
  const changes: ConversationItem[] = [];
  let nextOrder = startNextOrder;
  let extraHashed = 0;
  for (const [rowIdx, r] of rows.entries()) {
    if (r.replayKey !== undefined) {
      if (seen.has(r.replayKey)) continue;
      seen.add(r.replayKey);
      seenDelta.push(r.replayKey);
    }
    const native = resolveRowAnchor(r, aliases, aliasDelta);
    if (native === undefined) return undefined;
    for (const [blkIdx, [slot, body]] of r.blocks.entries()) {
      const id = `${r.role}:${native}:${slot}`;
      const was = items.get(id);
      if (was && was.owner !== (r.uuid ?? "") && !r.indexed) return undefined;
      const preHash = bodyHashes?.get(`${rowIdx}:${blkIdx}`);
      const hash = preHash ?? digestHex(body);
      if (preHash === undefined) extraHashed += utf8ByteLen(body);
      if (was?.hash === hash) continue;
      const order = was ? was.order : nextOrder++;
      const next: ConversationItem = { id, order, revision: r.line, role: r.role, text: body };
      const nextMeta: ClaudeItemMeta = { order, hash, owner: r.uuid ?? "" };
      items.set(id, nextMeta);
      itemDelta[id] = nextMeta;
      changes.push(next);
    }
  }
  return { nextOrder, seenDelta, aliasDelta, itemDelta, changes, extraHashed };
};

export function claudeConversationReducer(
  text: string,
  session: string,
  cwd: string,
  input: ClaudeReducerInput,
): ClaudeReducerOutput | undefined {
  const observeRetained =
    input.phase === "drop" ||
    input.phase === "stage" ||
    input.phase === "pull" ||
    input.stageId !== undefined;
  try {
    return runClaudeConversationReducer(text, session, cwd, input);
  } finally {
    if (observeRetained) notifyStageRetainedObserver();
  }
}

function runClaudeConversationReducer(
  text: string,
  session: string,
  cwd: string,
  input: ClaudeReducerInput,
): ClaudeReducerOutput | undefined {
  if (input.phase === "drop") return { phase: "drop", ...dropStagedChunks(input.stageIds) };
  if (input.phase === "stage") return handleStagePhase(text, session, cwd, input);
  if (input.phase === "pull") return handlePullPhase(session, cwd, input);
  const stageId = input.stageId;
  let staged: StagedChunk | undefined;
  let rows: ParsedVisibleRow[] = [];
  let count = 0;
  if (stageId !== undefined) {
    staged = STAGED_CHUNKS.get(stageId);
    const okState =
      input.phase === "reduce"
        ? Boolean(staged?.parsed || staged?.reduced)
        : Boolean(staged?.parsed);
    if (
      !staged ||
      staged.session !== session ||
      staged.cwd !== cwd ||
      staged.line !== input.line ||
      !okState
    ) {
      STAGED_CHUNKS.delete(stageId);
      return undefined;
    }
    rows = staged.parsed ?? [];
    count = staged.lineCount;
  } else {
    const parsed = parseChunkRows(text, session, cwd, input.line);
    if (!parsed) return undefined;
    rows = parsed.rows;
    count = parsed.count;
  }
  if (input.phase === "keys") {
    if (staged !== undefined && stageId !== undefined) {
      const keys = takeKeysPage(staged, input.maxBytes);
      if (!keys) {
        STAGED_CHUNKS.delete(stageId);
        return undefined;
      }
      if (!staged.hasVisible && !staged.hasAliases && keys.done === true)
        STAGED_CHUNKS.delete(stageId);
      return { phase: "keys", ...keys };
    }
    return { phase: "keys", ...extractKeys(rows, count) };
  }
  if (input.phase === "items") {
    if (staged !== undefined && stageId !== undefined) {
      if (!addStagedSeenAndAliases(staged, input.seen, input.aliases)) {
        STAGED_CHUNKS.delete(stageId);
        return undefined;
      }
      if (input.moreInputs === true) return { phase: "items", itemKeys: [], done: false };
      if (staged.itemAnchors === undefined) {
        const anchors = collectItemAnchors(rows, new Set(staged.inSeen), new Map(staged.inAliases));
        if (anchors === undefined) {
          STAGED_CHUNKS.delete(stageId);
          return undefined;
        }
        const interned: number[] = [];
        for (const a of anchors) {
          if (a === undefined || a === "") {
            interned.push(-1);
          } else {
            const id = internStagedStr(staged, a);
            if (id === undefined) {
              STAGED_CHUNKS.delete(stageId);
              return undefined;
            }
            interned.push(id);
          }
        }
        staged.itemAnchors = interned;
        staged.itemRowPos = 0;
        staged.itemBlkPos = 0;
        staged.emittedItemKeys.clear();
      }
      const page = takeItemKeysPage(staged, rows, input.maxBytes);
      if (!page) {
        STAGED_CHUNKS.delete(stageId);
        return undefined;
      }
      return { phase: "items", ...page };
    }
    const list = collectItemKeys(rows, new Set(input.seen), new Map(Object.entries(input.aliases)));
    return list === undefined ? undefined : { phase: "items", itemKeys: list };
  }
  if (staged !== undefined && stageId !== undefined) {
    if (!staged.reduced) {
      if (
        !addStagedSeenAndAliases(staged, input.seen, input.aliases) ||
        !addStagedItems(staged, input.items)
      ) {
        STAGED_CHUNKS.delete(stageId);
        return undefined;
      }
      if (input.moreInputs === true) return { phase: "reduce", done: false, hashedBytes: 0 };
      const cap = input.hashCap ?? Number.MAX_SAFE_INTEGER;
      const step = stepStagedBodyHashes(staged, rows, cap);
      const hashedBytes = step.hashed;
      if (!step.done) return { phase: "reduce", done: false, hashedBytes };
      const res = runStagedReduction(
        staged,
        rows,
        new Set(staged.inSeen),
        new Map(staged.inAliases),
        input.nextOrder,
        staged.bodyHashes,
      );
      if (!res) {
        STAGED_CHUNKS.delete(stageId);
        return undefined;
      }
      staged.reduced = true;
      staged.resultLine = input.line + count;
      staged.resultNextOrder = res.nextOrder;
      staged.pendingSeenDelta = res.seenDelta;
      staged.seenDeltaPos = 0;
      staged.pendingAliasDelta = Object.entries(res.aliasDelta);
      staged.aliasDeltaPos = 0;
      staged.reducedChanges = res.changes;
      staged.itemDeltaPos = 0;
      staged.parsed = undefined;
      staged.bodyHashes.clear();
      staged.inSeen.clear();
      staged.inAliases.clear();
      staged.inItems.clear();
      return takeReduceDeltaPage(stageId, staged, hashedBytes, input.maxBytes);
    }
    return takeReduceDeltaPage(stageId, staged, 0, input.maxBytes);
  }
  const res = runReduction(
    rows,
    new Set(input.seen),
    new Map(Object.entries(input.aliases)),
    new Map(Object.entries(input.items)),
    input.nextOrder,
  );
  if (!res) return undefined;
  return {
    phase: "reduce",
    line: input.line + count,
    nextOrder: res.nextOrder,
    seenDelta: res.seenDelta,
    aliasDelta: res.aliasDelta,
    itemDelta: res.itemDelta,
    changes: res.changes,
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

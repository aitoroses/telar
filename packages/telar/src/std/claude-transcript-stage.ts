import type { ConversationItem } from "../conversation.js";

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

export interface ClaudeKeysResult {
  readonly lines: number;
  readonly hasVisible: boolean;
  readonly replayKeys: readonly string[];
  readonly aliasKeys: readonly string[];
  readonly done?: boolean | undefined;
}

export interface ParsedVisibleRow {
  readonly line: number;
  readonly role: "user" | "assistant";
  readonly uuid: string | undefined;
  readonly primary: string | undefined;
  readonly indexed: boolean;
  readonly blocks: readonly (readonly [number, string])[];
  readonly replayKey: string | undefined;
}

export interface DigestState {
  h1: number;
  h2: number;
  h3: number;
  h4: number;
  len: number;
}

export interface HashAllowance {
  remaining: number;
  used: number;
}

export interface CompactItemMeta {
  readonly order: number;
  readonly hash: string;
  readonly ownerId: number;
}

export interface ReducedChangeRef {
  readonly anchorIdx: number;
  readonly role: ConversationItem["role"];
  readonly slot: number;
  readonly order: number;
  readonly revision: number;
  readonly hash: string;
  readonly ownerId: number;
  readonly text: string;
}

export const MAX_STAGED = 64;
export const MAX_STAGED_BYTES = 1_048_576;
export const MAX_CHUNK_KEYS = 512;
export const MAX_KEY_BYTES = 4_096;

export const newDigest = (): DigestState => ({
  h1: 0x811c9dc5,
  h2: 0x9e3779b1,
  h3: 0x85ebca77,
  h4: 0xc2b2ae3d,
  len: 0,
});

const hex32 = (n: number) => (n >>> 0).toString(16).padStart(8, "0");
const NON_PRINTABLE_ASCII = /[^\x20-\x7e]/;
const NEEDS_JSON_SLOW = /[^\x20-\x7e]|["\\]/;

export const hasLoneSurrogate = (s: string): boolean => {
  if (!NON_PRINTABLE_ASCII.test(s)) return false;
  for (let i = 0; i < s.length; i += 1) {
    const c = s.charCodeAt(i);
    if (c >= 0xd800 && c <= 0xdbff) {
      if (i + 1 >= s.length) return true;
      const lo = s.charCodeAt(i + 1);
      if (lo < 0xdc00 || lo > 0xdfff) return true;
      i += 1;
    } else if (c >= 0xdc00 && c <= 0xdfff) {
      return true;
    }
  }
  return false;
};

export const utf8CharBytes = (c: number, hasPair: boolean): number => {
  if (hasPair) return 4;
  if (c <= 0x7f) return 1;
  if (c <= 0x7ff) return 2;
  return 3;
};

export const jsonCharBytes = (c: number, hasPair: boolean): number => {
  if (hasPair) return 4;
  if (c >= 0xd800 && c <= 0xdfff) return 6;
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

export const utf8ByteLen = (s: string, start = 0, end: number = s.length): number => {
  if (end <= start) return 0;
  const sub = start === 0 && end === s.length ? s : s.slice(start, end);
  if (!NON_PRINTABLE_ASCII.test(sub)) return sub.length;
  let bytes = 0;
  for (let i = 0; i < sub.length; i += 1) {
    const c = sub.charCodeAt(i);
    const hasPair =
      c >= 0xd800 &&
      c <= 0xdbff &&
      i + 1 < sub.length &&
      sub.charCodeAt(i + 1) >= 0xdc00 &&
      sub.charCodeAt(i + 1) <= 0xdfff;
    bytes += utf8CharBytes(c, hasPair);
    if (hasPair) i += 1;
  }
  return bytes;
};

export const jsonStrUtf8Bytes = (s: string): number => {
  if (!NEEDS_JSON_SLOW.test(s)) return s.length + 2;
  let bytes = 2;
  for (let i = 0; i < s.length; i += 1) {
    const c = s.charCodeAt(i);
    const hasPair =
      c >= 0xd800 &&
      c <= 0xdbff &&
      i + 1 < s.length &&
      s.charCodeAt(i + 1) >= 0xdc00 &&
      s.charCodeAt(i + 1) <= 0xdfff;
    bytes += jsonCharBytes(c, hasPair);
    if (hasPair) i += 1;
  }
  return bytes;
};

const notifyDigestObserver = (bytes: number): void => {
  if (bytes <= 0) return;
  const obs: unknown = Reflect.get(globalThis, "__telar_observe_digest");
  if (typeof obs === "function") Reflect.apply(obs, undefined, [bytes]);
};

export const measureStagedChunkBytes = (st: StagedChunk): number => {
  let bytes = utf8ByteLen(st.curLine);
  for (const r of st.rawLines) bytes += utf8ByteLen(r.text) + utf8ByteLen(r.replayKey);
  if (st.parsed) {
    for (const r of st.parsed) {
      if (r.uuid !== undefined) bytes += utf8ByteLen(r.uuid);
      if (r.primary !== undefined) bytes += utf8ByteLen(r.primary);
      if (r.replayKey !== undefined) bytes += utf8ByteLen(r.replayKey);
      for (const [, text] of r.blocks) bytes += utf8ByteLen(text);
    }
  }
  for (const s of st.strPool) bytes += utf8ByteLen(s);
  for (const k of st.keysReplay) bytes += utf8ByteLen(k);
  for (const k of st.keysAlias) bytes += utf8ByteLen(k);
  for (const k of st.inSeen) bytes += utf8ByteLen(k);
  for (const [k, v] of st.inAliases) bytes += utf8ByteLen(k) + utf8ByteLen(v);
  for (const [k, v] of st.inItems) bytes += utf8ByteLen(k) + utf8ByteLen(v.hash);
  for (const k of st.emittedItemKeys) bytes += utf8ByteLen(k);
  for (const [k, v] of st.bodyHashes) bytes += utf8ByteLen(k) + utf8ByteLen(v);
  for (const k of st.pendingSeenDelta) bytes += utf8ByteLen(k);
  for (const [k, v] of st.pendingAliasDelta) bytes += utf8ByteLen(k) + utf8ByteLen(v);
  for (const ref of st.reducedChanges) {
    if (ref) bytes += utf8ByteLen(ref.hash) + utf8ByteLen(ref.text);
  }
  return bytes;
};

export const notifyStageRetainedObserver = (): void => {
  const obs: unknown = Reflect.get(globalThis, "__telar_observe_stage_retained");
  if (typeof obs !== "function") return;
  let total = 0;
  for (const st of STAGED_CHUNKS.values()) total += measureStagedChunkBytes(st);
  Reflect.apply(obs, undefined, [total]);
};

export const updateDigest = (
  d: DigestState,
  s: string,
  start = 0,
  end: number = s.length,
  knownBytes?: number,
): number => {
  const bytes = knownBytes ?? utf8ByteLen(s, start, end);
  notifyDigestObserver(bytes);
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
  return bytes;
};

export const updateDigestBounded = (
  d: DigestState,
  s: string,
  start: number,
  end: number,
  allow: HashAllowance,
): number | undefined => {
  const bytes = utf8ByteLen(s, start, end);
  if (bytes > allow.remaining) return undefined;
  allow.remaining -= bytes;
  allow.used += bytes;
  return updateDigest(d, s, start, end, bytes);
};

export const finishDigest = (d: DigestState): string =>
  `${d.len.toString(16)}:${hex32(d.h1)}${hex32(d.h2)}${hex32(d.h3)}${hex32(d.h4)}`;

export const digestHex = (s: string): string => {
  const d = newDigest();
  updateDigest(d, s);
  return finishDigest(d);
};

export const sliceJsonBounded = (
  text: string,
  start: number,
  budget: number,
): { end: number; used: number } => {
  if (budget <= 0 || start >= text.length) return { end: start, used: 0 };
  const fastEnd = Math.min(text.length, start + budget);
  if (!NEEDS_JSON_SLOW.test(text.slice(start, fastEnd))) {
    return { end: fastEnd, used: fastEnd - start };
  }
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

const sliceUtf8Bounded = (text: string, start: number, maxUtf8Bytes: number): number => {
  if (maxUtf8Bytes <= 0 || start >= text.length) return start;
  const fastEnd = Math.min(text.length, start + maxUtf8Bytes);
  if (!NON_PRINTABLE_ASCII.test(text.slice(start, fastEnd))) return fastEnd;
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
    const cost = utf8CharBytes(c, hasPair);
    if (used + cost > maxUtf8Bytes) break;
    used += cost;
    pos += step;
  }
  return pos;
};

interface RawStagedLine {
  readonly text: string;
  readonly replayKey: string;
}

export interface StagedChunk {
  readonly session: string;
  readonly cwd: string;
  readonly line: number;
  totalBytes: number;
  retainedInputBytes: number;
  curLine: string;
  curDigest: DigestState;
  pendingCr: boolean;
  rawLines: RawStagedLine[];
  parsed: ParsedVisibleRow[] | undefined;
  lineCount: number;
  hasVisible: boolean;
  hasAliases: boolean;
  keysReplay: string[];
  keysAlias: string[];
  keysReplayPos: number;
  keysAliasPos: number;
  strPool: string[];
  strIds: Map<string, number>;
  inSeen: Set<string>;
  inAliases: Map<string, string>;
  inItems: Map<string, CompactItemMeta>;
  itemAnchors: number[] | undefined;
  itemRowPos: number;
  itemBlkPos: number;
  emittedItemKeys: Set<string>;
  hashRow: number;
  hashBlock: number;
  hashPos: number;
  bodyDigest: DigestState;
  bodyHashes: Map<string, string>;
  reduced: boolean;
  resultLine: number;
  resultNextOrder: number;
  pendingSeenDelta: string[];
  seenDeltaPos: number;
  pendingAliasDelta: (readonly [string, string])[];
  aliasDeltaPos: number;
  reducedChanges: (ReducedChangeRef | undefined)[];
  itemDeltaPos: number;
  pullIndex: number;
  pullPos: number;
}

export const internStagedStr = (st: StagedChunk, s: string): number | undefined => {
  const existing = st.strIds.get(s);
  if (existing !== undefined) return existing;
  const b = utf8ByteLen(s);
  if (st.retainedInputBytes + b > MAX_STAGED_BYTES) return undefined;
  st.retainedInputBytes += b;
  const id = st.strPool.length;
  st.strPool.push(s);
  st.strIds.set(s, id);
  return id;
};

export const STAGED_CHUNKS: Map<string, StagedChunk> = new Map<string, StagedChunk>();

export const createStagedChunk = (
  stageId: string,
  session: string,
  cwd: string,
  line: number,
): StagedChunk | undefined => {
  STAGED_CHUNKS.delete(stageId);
  if (STAGED_CHUNKS.size >= MAX_STAGED) return undefined;
  const st: StagedChunk = {
    session,
    cwd,
    line,
    totalBytes: 0,
    retainedInputBytes: 0,
    curLine: "",
    curDigest: newDigest(),
    pendingCr: false,
    rawLines: [],
    parsed: undefined,
    lineCount: 0,
    hasVisible: false,
    hasAliases: false,
    keysReplay: [],
    keysAlias: [],
    keysReplayPos: 0,
    keysAliasPos: 0,
    strPool: [],
    strIds: new Map(),
    inSeen: new Set(),
    inAliases: new Map(),
    inItems: new Map(),
    itemAnchors: undefined,
    itemRowPos: 0,
    itemBlkPos: 0,
    emittedItemKeys: new Set(),
    hashRow: 0,
    hashBlock: 0,
    hashPos: 0,
    bodyDigest: newDigest(),
    bodyHashes: new Map(),
    reduced: false,
    resultLine: 0,
    resultNextOrder: 0,
    pendingSeenDelta: [],
    seenDeltaPos: 0,
    pendingAliasDelta: [],
    aliasDeltaPos: 0,
    reducedChanges: [],
    itemDeltaPos: 0,
    pullIndex: 0,
    pullPos: 0,
  };
  STAGED_CHUNKS.set(stageId, st);
  return st;
};

export const dropStagedChunks = (
  stageIds: readonly string[],
): { readonly dropped: number; readonly confirmed: readonly string[] } => {
  let dropped = 0;
  const confirmed: string[] = [];
  for (const id of stageIds) {
    if (STAGED_CHUNKS.delete(id)) dropped += 1;
    if (!STAGED_CHUNKS.has(id)) confirmed.push(id);
  }
  return { dropped, confirmed };
};

export const feedStagedFragment = (
  st: StagedChunk,
  fragment: string,
  hashCap?: number,
): number | undefined => {
  const fragBytes = utf8ByteLen(fragment);
  if (st.totalBytes + fragBytes > MAX_STAGED_BYTES) return undefined;
  st.totalBytes += fragBytes;
  const allow: HashAllowance = {
    remaining: hashCap === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, hashCap),
    used: 0,
  };
  let segStart = 0;
  while (segStart < fragment.length) {
    const lf = fragment.indexOf("\n", segStart);
    const cr = fragment.indexOf("\r", segStart);
    const next = lf === -1 ? cr : cr === -1 ? lf : lf < cr ? lf : cr;
    if (next === -1) break;
    const ch = fragment.charCodeAt(next);
    if (ch === 0x0a) {
      if (next > segStart) {
        if (st.pendingCr) {
          if (updateDigestBounded(st.curDigest, "\r", 0, 1, allow) === undefined) return undefined;
          st.curLine += "\r";
          st.pendingCr = false;
        }
        const piece = fragment.slice(segStart, next);
        if (updateDigestBounded(st.curDigest, piece, 0, piece.length, allow) === undefined)
          return undefined;
        st.curLine += piece;
      }
      st.pendingCr = false;
      st.rawLines.push({ text: st.curLine, replayKey: finishDigest(st.curDigest) });
      st.curLine = "";
      st.curDigest = newDigest();
      segStart = next + 1;
      continue;
    }
    if (st.pendingCr) {
      if (updateDigestBounded(st.curDigest, "\r", 0, 1, allow) === undefined) return undefined;
      st.curLine += "\r";
      st.pendingCr = false;
    }
    if (next > segStart) {
      const piece = fragment.slice(segStart, next);
      if (updateDigestBounded(st.curDigest, piece, 0, piece.length, allow) === undefined)
        return undefined;
      st.curLine += piece;
    }
    st.pendingCr = true;
    segStart = next + 1;
  }
  if (fragment.length > segStart) {
    if (st.pendingCr) {
      if (updateDigestBounded(st.curDigest, "\r", 0, 1, allow) === undefined) return undefined;
      st.curLine += "\r";
      st.pendingCr = false;
    }
    const piece = fragment.slice(segStart);
    if (updateDigestBounded(st.curDigest, piece, 0, piece.length, allow) === undefined)
      return undefined;
    st.curLine += piece;
  }
  return allow.used;
};

export const takeKeysPage = (
  st: StagedChunk,
  maxBytes: number | undefined,
): ClaudeKeysResult | undefined => {
  if (st.keysReplay.length > MAX_CHUNK_KEYS || st.keysAlias.length > MAX_CHUNK_KEYS)
    return undefined;
  const cap = maxBytes === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, maxBytes - 192);
  let used = 0;
  const replayKeys: string[] = [];
  const aliasKeys: string[] = [];
  while (st.keysReplayPos < st.keysReplay.length) {
    const k = st.keysReplay[st.keysReplayPos];
    if (k === undefined) break;
    if (utf8ByteLen(k) > MAX_KEY_BYTES) return undefined;
    const cost = jsonStrUtf8Bytes(k) + 1;
    if (used + cost > cap) break;
    replayKeys.push(k);
    used += cost;
    st.keysReplayPos += 1;
  }
  while (st.keysReplayPos >= st.keysReplay.length && st.keysAliasPos < st.keysAlias.length) {
    const k = st.keysAlias[st.keysAliasPos];
    if (k === undefined) break;
    if (utf8ByteLen(k) > MAX_KEY_BYTES) return undefined;
    const cost = jsonStrUtf8Bytes(k) + 1;
    if (used + cost > cap) break;
    aliasKeys.push(k);
    used += cost;
    st.keysAliasPos += 1;
  }
  const done = st.keysReplayPos >= st.keysReplay.length && st.keysAliasPos >= st.keysAlias.length;
  if (done) {
    st.keysReplay = [];
    st.keysAlias = [];
  }
  return {
    lines: st.lineCount,
    hasVisible: st.hasVisible,
    replayKeys,
    aliasKeys,
    done,
  };
};

export const takeItemKeysPage = (
  st: StagedChunk,
  rows: readonly ParsedVisibleRow[],
  maxBytes: number | undefined,
): { readonly itemKeys: readonly string[]; readonly done: boolean } | undefined => {
  const anchors = st.itemAnchors;
  if (!anchors) return { itemKeys: [], done: true };
  const cap = maxBytes === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, maxBytes - 128);
  let used = 0;
  const itemKeys: string[] = [];
  while (st.itemRowPos < rows.length) {
    const r = rows[st.itemRowPos];
    const anchorId = anchors[st.itemRowPos];
    const anchor = anchorId === undefined || anchorId < 0 ? undefined : st.strPool[anchorId];
    if (!r || anchorId === undefined || anchorId < 0 || anchor === undefined || anchor === "") {
      st.itemRowPos += 1;
      st.itemBlkPos = 0;
      continue;
    }
    if (st.itemBlkPos >= r.blocks.length) {
      st.itemRowPos += 1;
      st.itemBlkPos = 0;
      continue;
    }
    const blk = r.blocks[st.itemBlkPos];
    if (!blk) {
      st.itemBlkPos += 1;
      continue;
    }
    const compactKey = `${r.role}:${anchorId}:${blk[0]}`;
    const key = `${r.role}:${anchor}:${blk[0]}`;
    if (utf8ByteLen(key) > MAX_KEY_BYTES) return undefined;
    if (st.emittedItemKeys.has(compactKey)) {
      st.itemBlkPos += 1;
      continue;
    }
    if (st.emittedItemKeys.size >= MAX_CHUNK_KEYS) return undefined;
    const cost = jsonStrUtf8Bytes(key) + 1;
    if (used + cost > cap) break;
    st.emittedItemKeys.add(compactKey);
    itemKeys.push(key);
    used += cost;
    st.itemBlkPos += 1;
  }
  const done = st.itemRowPos >= rows.length;
  if (done) {
    st.itemAnchors = undefined;
    st.emittedItemKeys.clear();
  }
  return { itemKeys, done };
};

export const stepStagedBodyHashes = (
  st: StagedChunk,
  rows: readonly ParsedVisibleRow[],
  hashCap: number,
): { done: boolean; hashed: number } => {
  const seen = new Set(st.inSeen);
  for (let i = 0; i < st.hashRow && i < rows.length; i += 1) {
    const prev = rows[i];
    if (prev?.replayKey !== undefined) seen.add(prev.replayKey);
  }
  const allow: HashAllowance = { remaining: Math.max(0, hashCap), used: 0 };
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
      if (allow.remaining === 0) return { done: false, hashed: allow.used };
      const end = sliceUtf8Bounded(body, st.hashPos, allow.remaining);
      if (end === st.hashPos && st.hashPos < body.length)
        return { done: false, hashed: allow.used };
      if (end > st.hashPos) {
        const doneBytes = updateDigestBounded(st.bodyDigest, body, st.hashPos, end, allow);
        if (doneBytes === undefined) return { done: false, hashed: allow.used };
        st.hashPos = end;
      }
      if (st.hashPos < body.length) return { done: false, hashed: allow.used };
      st.bodyHashes.set(key, finishDigest(st.bodyDigest));
      st.bodyDigest = newDigest();
      st.hashPos = 0;
    }
    st.hashBlock += 1;
  }
  return { done: true, hashed: allow.used };
};

const changeRefId = (anchors: readonly string[], ref: ReducedChangeRef): string =>
  `${ref.role}:${anchors[ref.anchorIdx] ?? ""}:${ref.slot}`;

const itemMetaJsonBytes = (key: string, m: ClaudeItemMeta): number =>
  jsonStrUtf8Bytes(key) +
  44 +
  String(m.order).length +
  jsonStrUtf8Bytes(m.hash) +
  jsonStrUtf8Bytes(m.owner);

const inlineChangeJsonBytes = (id: string, ref: ReducedChangeRef): number =>
  56 +
  jsonStrUtf8Bytes(id) +
  String(ref.order).length +
  String(ref.revision).length +
  ref.role.length +
  jsonStrUtf8Bytes(ref.text);

export type ClaudeReduceDeltaPage =
  | {
      readonly phase: "reduce";
      readonly done: false;
      readonly hashedBytes: number;
      readonly seenDelta: readonly string[];
      readonly aliasDelta: Readonly<Record<string, string>>;
      readonly itemDelta: Readonly<Record<string, ClaudeItemMeta>>;
    }
  | {
      readonly phase: "reduce";
      readonly done: true;
      readonly hashedBytes: number;
      readonly line: number;
      readonly nextOrder: number;
      readonly seenDelta: readonly string[];
      readonly aliasDelta: Readonly<Record<string, string>>;
      readonly itemDelta: Readonly<Record<string, ClaudeItemMeta>>;
      readonly changes: readonly ConversationItem[];
      readonly changeCount: number;
    };

export const takeReduceDeltaPage = (
  stageId: string,
  st: StagedChunk,
  hashedBytes: number,
  maxBytes: number | undefined,
): ClaudeReduceDeltaPage => {
  const cap = maxBytes === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, maxBytes - 224);
  let used = 0;
  const seenDelta: string[] = [];
  const aliasDelta: Record<string, string> = {};
  const itemDelta: Record<string, ClaudeItemMeta> = {};

  while (st.seenDeltaPos < st.pendingSeenDelta.length) {
    const k = st.pendingSeenDelta[st.seenDeltaPos];
    if (k === undefined) break;
    const cost = jsonStrUtf8Bytes(k) + 1;
    if (used + cost > cap) break;
    seenDelta.push(k);
    used += cost;
    st.seenDeltaPos += 1;
  }
  while (
    st.seenDeltaPos >= st.pendingSeenDelta.length &&
    st.aliasDeltaPos < st.pendingAliasDelta.length
  ) {
    const pair = st.pendingAliasDelta[st.aliasDeltaPos];
    if (!pair) break;
    const cost = jsonStrUtf8Bytes(pair[0]) + jsonStrUtf8Bytes(pair[1]) + 2;
    if (used + cost > cap) break;
    aliasDelta[pair[0]] = pair[1];
    used += cost;
    st.aliasDeltaPos += 1;
  }
  while (
    st.seenDeltaPos >= st.pendingSeenDelta.length &&
    st.aliasDeltaPos >= st.pendingAliasDelta.length &&
    st.itemDeltaPos < st.reducedChanges.length
  ) {
    const ref = st.reducedChanges[st.itemDeltaPos];
    if (!ref) {
      st.itemDeltaPos += 1;
      continue;
    }
    const id = changeRefId(st.strPool, ref);
    const meta: ClaudeItemMeta = {
      order: ref.order,
      hash: ref.hash,
      owner: st.strPool[ref.ownerId] ?? "",
    };
    const cost = itemMetaJsonBytes(id, meta);
    if (used + cost > cap) break;
    itemDelta[id] = meta;
    used += cost;
    st.itemDeltaPos += 1;
  }

  const deltaDone =
    st.seenDeltaPos >= st.pendingSeenDelta.length &&
    st.aliasDeltaPos >= st.pendingAliasDelta.length &&
    st.itemDeltaPos >= st.reducedChanges.length;
  if (!deltaDone) {
    return {
      phase: "reduce" as const,
      done: false as const,
      hashedBytes,
      seenDelta,
      aliasDelta,
      itemDelta,
    };
  }
  st.pendingSeenDelta = [];
  st.pendingAliasDelta = [];
  const totalChanges = st.reducedChanges.length;
  let changesCost = 0;
  let canInline = totalChanges === 0 || maxBytes !== undefined;
  if (canInline && totalChanges > 0) {
    for (const ref of st.reducedChanges) {
      if (!ref) continue;
      const id = changeRefId(st.strPool, ref);
      changesCost += inlineChangeJsonBytes(id, ref);
      if (used + changesCost > cap) {
        canInline = false;
        break;
      }
    }
  }
  if (totalChanges === 0 || canInline) {
    const allChanges: ConversationItem[] = [];
    for (const ref of st.reducedChanges) {
      if (!ref) continue;
      allChanges.push({
        id: changeRefId(st.strPool, ref),
        order: ref.order,
        revision: ref.revision,
        role: ref.role,
        text: ref.text,
      });
    }
    STAGED_CHUNKS.delete(stageId);
    return {
      phase: "reduce" as const,
      done: true as const,
      hashedBytes,
      line: st.resultLine,
      nextOrder: st.resultNextOrder,
      seenDelta,
      aliasDelta,
      itemDelta,
      changes: allChanges,
      changeCount: allChanges.length,
    };
  }
  return {
    phase: "reduce" as const,
    done: true as const,
    hashedBytes,
    line: st.resultLine,
    nextOrder: st.resultNextOrder,
    seenDelta,
    aliasDelta,
    itemDelta,
    changes: [] as readonly ConversationItem[],
    changeCount: totalChanges,
  };
};

export const handlePullPhase = (
  session: string,
  cwd: string,
  input: { readonly stageId: string; readonly line: number; readonly maxBytes: number },
):
  | {
      readonly phase: "pull";
      readonly done: boolean;
      readonly chunks: readonly ClaudeChangeChunk[];
    }
  | undefined => {
  const st = STAGED_CHUNKS.get(input.stageId);
  if (!st || st.session !== session || st.cwd !== cwd || st.line !== input.line || !st.reduced) {
    STAGED_CHUNKS.delete(input.stageId);
    return undefined;
  }
  const chunks: ClaudeChangeChunk[] = [];
  let rem = Math.max(0, input.maxBytes - 80);
  while (st.pullIndex < st.reducedChanges.length) {
    const ref = st.reducedChanges[st.pullIndex];
    if (!ref) {
      st.pullIndex += 1;
      st.pullPos = 0;
      continue;
    }
    const id = changeRefId(st.strPool, ref);
    const overhead =
      76 +
      String(st.pullIndex).length +
      jsonStrUtf8Bytes(id) +
      String(ref.order).length +
      String(ref.revision).length +
      ref.role.length;
    if (overhead >= rem) break;
    const room = rem - overhead;
    const { end, used } = sliceJsonBounded(ref.text, st.pullPos, room);
    if (end === st.pullPos && st.pullPos < ref.text.length) break;
    const complete = end >= ref.text.length;
    chunks.push({
      index: st.pullIndex,
      id,
      order: ref.order,
      revision: ref.revision,
      role: ref.role,
      text: ref.text.slice(st.pullPos, end),
      complete,
    });
    rem -= overhead + used;
    if (complete) {
      st.reducedChanges[st.pullIndex] = undefined;
      st.pullIndex += 1;
      st.pullPos = 0;
    } else {
      st.pullPos = end;
      break;
    }
  }
  const done = st.pullIndex >= st.reducedChanges.length;
  if (done) STAGED_CHUNKS.delete(input.stageId);
  return { phase: "pull" as const, done, chunks };
};

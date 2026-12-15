import type { ConversationItem } from "../conversation.js";

export interface ClaudeItemMeta {
  readonly order: number;
  readonly hash: string;
  readonly owner: string;
}

export interface ClaudeChangeChunk {
  readonly index: number;
  readonly id: string;
  readonly anchorPrefix?: string | undefined;
  readonly anchorIdx?: number | undefined;
  readonly slot?: number | undefined;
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

export interface StagedParsedRow {
  readonly line: number;
  readonly role: "user" | "assistant";
  readonly uuidId: number;
  readonly primaryId: number;
  readonly indexed: boolean;
  readonly blocks: (readonly [number, string, number] | undefined)[];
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

export type DigestWords = readonly [number, number, number, number];

export interface CompactItemMeta {
  readonly order: number;
  readonly hash: DigestWords;
  readonly ownerId: number;
}

export type CompactAnchor = readonly [string, number];
export type CompactItemRefTuple = readonly [string, string, number, number];
export type CompactItemMetaTuple = readonly [
  string,
  string,
  number,
  number,
  number,
  string,
  number,
];

export interface ReducedChangeRef {
  readonly anchorPrefix: string;
  readonly anchorIdx: number;
  readonly role: ConversationItem["role"];
  readonly slot: number;
  readonly order: number;
  readonly revision: number;
  hash: DigestWords | undefined;
  readonly ownerId: number;
  readonly text: string;
  readonly textBytes: number;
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
const HEX32_RE = /^[0-9a-f]{32}$/;

export const finishDigestWords = (d: DigestState): DigestWords => [
  d.h1 >>> 0,
  d.h2 >>> 0,
  d.h3 >>> 0,
  d.h4 >>> 0,
];

export const formatDigestWords = (w: DigestWords): string =>
  `${hex32(w[0])}${hex32(w[1])}${hex32(w[2])}${hex32(w[3])}`;

export const parseDigestHex = (s: string): DigestWords | undefined => {
  if (!HEX32_RE.test(s)) return undefined;
  return [
    Number.parseInt(s.slice(0, 8), 16) >>> 0,
    Number.parseInt(s.slice(8, 16), 16) >>> 0,
    Number.parseInt(s.slice(16, 24), 16) >>> 0,
    Number.parseInt(s.slice(24, 32), 16) >>> 0,
  ];
};

export const digestWordsEqual = (a: DigestWords, b: DigestWords): boolean =>
  a[0] === b[0] && a[1] === b[1] && a[2] === b[2] && a[3] === b[3];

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

export const roleCode = (role: ConversationItem["role"]): string => (role === "user" ? "u" : "a");

export const formatAnchor = (prefix: string, body: string): string =>
  prefix === "" ? body : `${prefix}:${body}`;

export const splitAnchor = (anchor: string): readonly [string, string] => {
  if (anchor.startsWith("u:")) return ["u", anchor.slice(2)];
  if (anchor.startsWith("m:")) return ["m", anchor.slice(2)];
  return ["", anchor];
};

const notifyDigestObserver = (bytes: number): void => {
  if (bytes <= 0) return;
  const obs: unknown = Reflect.get(globalThis, "__telar_observe_digest");
  if (typeof obs === "function") Reflect.apply(obs, undefined, [bytes]);
};

export const measureStagedChunkBytes = (st: StagedChunk): number => {
  let bytes = utf8ByteLen(st.curLine) + st.strPoolBytes;
  for (const r of st.parsed ?? st.pendingRows) {
    if (r.replayKey !== undefined) bytes += utf8ByteLen(r.replayKey);
    for (const blk of r.blocks) {
      if (blk !== undefined) bytes += blk[2];
    }
  }
  for (const k of st.keysReplay) bytes += utf8ByteLen(k);
  for (const k of st.inSeen) bytes += utf8ByteLen(k);
  bytes += st.inAliases.size * 16;
  for (const [k, slots] of st.inItems) bytes += utf8ByteLen(k) + slots.size * 16;
  for (const k of st.emittedItemKeys) bytes += utf8ByteLen(k);
  for (const k of st.pendingSeenDelta) bytes += utf8ByteLen(k);
  bytes += st.pendingAliasDelta.length * 16;
  for (const ref of st.reducedChanges) {
    if (ref) bytes += (ref.hash === undefined ? 0 : 16) + ref.textBytes;
  }
  return bytes;
};

export const withinStagedBudget = (st: StagedChunk): boolean =>
  measureStagedChunkBytes(st) <= MAX_STAGED_BYTES;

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
  const done = updateDigest(d, s, start, end, bytes);
  allow.remaining -= done;
  allow.used += done;
  return done;
};

export const finishDigest = (d: DigestState): string =>
  `${hex32(d.h1)}${hex32(d.h2)}${hex32(d.h3)}${hex32(d.h4)}`;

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

export const sliceUtf8Bounded = (text: string, start: number, maxUtf8Bytes: number): number => {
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

export interface StagedChunk {
  readonly session: string;
  readonly cwd: string;
  readonly line: number;
  totalBytes: number;
  curLine: string;
  curDigest: DigestState;
  pendingCr: boolean;
  pendingRows: StagedParsedRow[];
  parsed: StagedParsedRow[] | undefined;
  lineCount: number;
  hasVisible: boolean;
  hasAliases: boolean;
  keysReplay: string[];
  keysAlias: (readonly ["u" | "um" | "m", number])[];
  keysReplayPos: number;
  keysAliasPos: number;
  strPool: string[];
  strPoolBytes: number;
  strIds: Map<string, number>;
  sentPoolPos: number;
  inSeen: Set<string>;
  inAliases: Map<number, number>;
  inItems: Map<string, Map<number, CompactItemMeta>>;
  inItemCount: number;
  itemAnchors: (CompactAnchor | undefined)[] | undefined;
  itemRowPos: number;
  itemBlkPos: number;
  emittedItemKeys: Set<string>;
  reduceStarted: boolean;
  reduceNextOrder: number;
  reduceRowAnchor: CompactAnchor | undefined;
  reduceRowOwnerId: number;
  reduceRowSkipped: boolean;
  reduceRowReady: boolean;
  hashRow: number;
  hashBlock: number;
  hashPos: number;
  bodyDigest: DigestState;
  reduced: boolean;
  resultLine: number;
  resultNextOrder: number;
  pendingSeenDelta: string[];
  seenDeltaPos: number;
  pendingAliasDelta: (readonly [number, number])[];
  aliasDeltaPos: number;
  reducedChanges: (ReducedChangeRef | undefined)[];
  latestChangeIdx: Map<string, number>;
  itemDeltaPos: number;
  pullIndex: number;
  pullPos: number;
}

export const internStagedStr = (st: StagedChunk, s: string): number | undefined => {
  const existing = st.strIds.get(s);
  if (existing !== undefined) return existing;
  const b = utf8ByteLen(s);
  if (measureStagedChunkBytes(st) + b > MAX_STAGED_BYTES) return undefined;
  const id = st.strPool.length;
  st.strPool.push(s);
  st.strPoolBytes += b;
  st.strIds.set(s, id);
  return id;
};

const aliasPrefixes = ["", "u:", "um:", "m:"] as const;

export function aliasRef(st: StagedChunk, raw: string, create: boolean): number | undefined {
  const tag = raw.startsWith("u:") ? 1 : raw.startsWith("um:") ? 2 : raw.startsWith("m:") ? 3 : 0;
  const body = raw.slice(aliasPrefixes[tag].length);
  const id = create ? internStagedStr(st, body) : st.strIds.get(body);
  return id === undefined ? undefined : id * aliasPrefixes.length + tag;
}

export function aliasValueRef(st: StagedChunk, raw: string): number | undefined {
  const id = st.strIds.get(raw);
  return id === undefined ? aliasRef(st, raw, true) : id * aliasPrefixes.length;
}

export function expandAlias(st: StagedChunk, ref: number): string {
  const body = st.strPool[Math.floor(ref / aliasPrefixes.length)];
  const prefix = aliasPrefixes[ref % aliasPrefixes.length];
  if (body === undefined || prefix === undefined) throw new Error("invalid staged alias");
  return prefix + body;
}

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
    curLine: "",
    curDigest: newDigest(),
    pendingCr: false,
    pendingRows: [],
    parsed: undefined,
    lineCount: 0,
    hasVisible: false,
    hasAliases: false,
    keysReplay: [],
    keysAlias: [],
    keysReplayPos: 0,
    keysAliasPos: 0,
    strPool: [],
    strPoolBytes: 0,
    strIds: new Map(),
    sentPoolPos: 0,
    inSeen: new Set(),
    inAliases: new Map(),
    inItems: new Map(),
    inItemCount: 0,
    itemAnchors: undefined,
    itemRowPos: 0,
    itemBlkPos: 0,
    emittedItemKeys: new Set(),
    reduceStarted: false,
    reduceNextOrder: 0,
    reduceRowAnchor: undefined,
    reduceRowOwnerId: -1,
    reduceRowSkipped: false,
    reduceRowReady: false,
    hashRow: 0,
    hashBlock: 0,
    hashPos: 0,
    bodyDigest: newDigest(),
    reduced: false,
    resultLine: 0,
    resultNextOrder: 0,
    pendingSeenDelta: [],
    seenDeltaPos: 0,
    pendingAliasDelta: [],
    aliasDeltaPos: 0,
    reducedChanges: [],
    latestChangeIdx: new Map(),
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
  finishLine: (stage: StagedChunk) => boolean,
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
      if (!finishLine(st)) return undefined;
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
  if (!withinStagedBudget(st)) return undefined;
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
    const ref = st.keysAlias[st.keysAliasPos];
    if (!ref) return undefined;
    const body = st.strPool[ref[1]];
    if (body === undefined) return undefined;
    const k = formatAnchor(ref[0], body);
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

const flushNewPoolEntries = (
  st: StagedChunk,
  cap: number,
  usedRef: { used: number },
): { readonly entries: readonly string[]; readonly done: boolean } => {
  const entries: string[] = [];
  while (st.sentPoolPos < st.strPool.length) {
    const s = st.strPool[st.sentPoolPos];
    if (s === undefined) break;
    const cost = jsonStrUtf8Bytes(s) + 1;
    if (usedRef.used + cost > cap) return { entries, done: false };
    entries.push(s);
    usedRef.used += cost;
    st.sentPoolPos += 1;
  }
  return { entries, done: true };
};

export const takeItemKeysPage = (
  st: StagedChunk,
  rows: readonly StagedParsedRow[],
  maxBytes: number | undefined,
):
  | {
      readonly itemKeys: readonly string[];
      readonly itemPool: readonly string[];
      readonly itemRefs: readonly CompactItemRefTuple[];
      readonly done: boolean;
    }
  | undefined => {
  const anchors = st.itemAnchors;
  if (!anchors) return { itemKeys: [], itemPool: [], itemRefs: [], done: true };
  const cap = maxBytes === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, maxBytes - 192);
  const usedRef = { used: 0 };
  const poolOut = flushNewPoolEntries(st, cap, usedRef);
  const itemRefs: CompactItemRefTuple[] = [];
  if (poolOut.done) {
    while (st.itemRowPos < rows.length) {
      const r = rows[st.itemRowPos];
      const anchor = anchors[st.itemRowPos];
      if (!r || !anchor) {
        st.itemRowPos += 1;
        st.itemBlkPos = 0;
        continue;
      }
      const [prefix, anchorId] = anchor;
      const body = st.strPool[anchorId];
      if (body === undefined || (prefix === "" && body === "")) {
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
      const fullAnchor = formatAnchor(prefix, body);
      const keyBytes = r.role.length + 1 + utf8ByteLen(fullAnchor) + 1 + String(blk[0]).length;
      if (keyBytes > MAX_KEY_BYTES) return undefined;
      const rc = roleCode(r.role);
      const compactKey = `${rc}:${prefix}:${anchorId}:${blk[0]}`;
      if (st.emittedItemKeys.has(compactKey)) {
        st.itemBlkPos += 1;
        continue;
      }
      if (st.emittedItemKeys.size >= MAX_CHUNK_KEYS) return undefined;
      const cost = 12 + String(anchorId).length + String(blk[0]).length;
      if (usedRef.used + cost > cap) break;
      st.emittedItemKeys.add(compactKey);
      itemRefs.push([rc, prefix, anchorId, blk[0]]);
      usedRef.used += cost;
      st.itemBlkPos += 1;
    }
  }
  const done = poolOut.done && st.itemRowPos >= rows.length;
  if (done) {
    st.itemAnchors = undefined;
    st.emittedItemKeys.clear();
  }
  return { itemKeys: [], itemPool: poolOut.entries, itemRefs, done };
};

const changeRefId = (pool: readonly string[], ref: ReducedChangeRef): string =>
  `${ref.role}:${formatAnchor(ref.anchorPrefix, pool[ref.anchorIdx] ?? "")}:${ref.slot}`;

const compactMetaTupleBytes = (t: CompactItemMetaTuple): number =>
  20 +
  t[0].length +
  t[1].length +
  String(t[2]).length +
  String(t[3]).length +
  String(t[4]).length +
  jsonStrUtf8Bytes(t[5]) +
  String(t[6]).length;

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
      readonly deltaPool: readonly string[];
      readonly itemDeltaCompact: readonly CompactItemMetaTuple[];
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
      readonly deltaPool: readonly string[];
      readonly itemDeltaCompact: readonly CompactItemMetaTuple[];
      readonly changes: readonly ConversationItem[];
      readonly changeCount: number;
    };

export const takeReduceDeltaPage = (
  stageId: string,
  st: StagedChunk,
  hashedBytes: number,
  maxBytes: number | undefined,
): ClaudeReduceDeltaPage => {
  const cap = maxBytes === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, maxBytes - 288);
  const usedRef = { used: 0 };
  const seenDelta: string[] = [];
  const aliasDelta: Record<string, string> = {};
  const itemDelta: Record<string, ClaudeItemMeta> = {};
  const itemDeltaCompact: CompactItemMetaTuple[] = [];
  const poolOut = flushNewPoolEntries(st, cap, usedRef);

  if (poolOut.done) {
    while (st.seenDeltaPos < st.pendingSeenDelta.length) {
      const k = st.pendingSeenDelta[st.seenDeltaPos];
      if (k === undefined) break;
      const cost = jsonStrUtf8Bytes(k) + 1;
      if (usedRef.used + cost > cap) break;
      seenDelta.push(k);
      usedRef.used += cost;
      st.seenDeltaPos += 1;
    }
    while (
      st.seenDeltaPos >= st.pendingSeenDelta.length &&
      st.aliasDeltaPos < st.pendingAliasDelta.length
    ) {
      const pair = st.pendingAliasDelta[st.aliasDeltaPos];
      if (!pair) break;
      const key = expandAlias(st, pair[0]);
      const value = expandAlias(st, pair[1]);
      const cost = jsonStrUtf8Bytes(key) + jsonStrUtf8Bytes(value) + 2;
      if (usedRef.used + cost > cap) break;
      aliasDelta[key] = value;
      usedRef.used += cost;
      st.aliasDeltaPos += 1;
    }
    while (
      st.seenDeltaPos >= st.pendingSeenDelta.length &&
      st.aliasDeltaPos >= st.pendingAliasDelta.length &&
      st.itemDeltaPos < st.reducedChanges.length
    ) {
      const ref = st.reducedChanges[st.itemDeltaPos];
      if (!ref || ref.hash === undefined) {
        st.itemDeltaPos += 1;
        continue;
      }
      const tuple: CompactItemMetaTuple = [
        roleCode(ref.role),
        ref.anchorPrefix,
        ref.anchorIdx,
        ref.slot,
        ref.order,
        formatDigestWords(ref.hash),
        ref.ownerId,
      ];
      const cost = compactMetaTupleBytes(tuple);
      if (usedRef.used + cost > cap) break;
      itemDeltaCompact.push(tuple);
      ref.hash = undefined;
      usedRef.used += cost;
      st.itemDeltaPos += 1;
    }
  }

  const deltaDone =
    poolOut.done &&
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
      deltaPool: poolOut.entries,
      itemDeltaCompact,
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
      if (usedRef.used + changesCost > cap) {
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
      deltaPool: poolOut.entries,
      itemDeltaCompact,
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
    deltaPool: poolOut.entries,
    itemDeltaCompact,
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
    const overhead =
      120 +
      String(st.pullIndex).length +
      ref.anchorPrefix.length +
      String(ref.anchorIdx).length +
      String(ref.slot).length +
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
      id: "",
      anchorPrefix: ref.anchorPrefix,
      anchorIdx: ref.anchorIdx,
      slot: ref.slot,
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

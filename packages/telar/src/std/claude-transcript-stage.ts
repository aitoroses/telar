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

export const newDigest = (): DigestState => ({
  h1: 0x811c9dc5,
  h2: 0x9e3779b1,
  h3: 0x85ebca77,
  h4: 0xc2b2ae3d,
  len: 0,
});

const hex32 = (n: number) => (n >>> 0).toString(16).padStart(8, "0");

export const utf8CharBytes = (c: number, hasPair: boolean): number => {
  if (hasPair) return 4;
  if (c <= 0x7f) return 1;
  if (c <= 0x7ff) return 2;
  return 3;
};

export const jsonCharBytes = (c: number, hasPair: boolean): number => {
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

export const utf8ByteLen = (s: string, start = 0, end: number = s.length): number => {
  let bytes = 0;
  for (let i = start; i < end; i += 1) {
    const c = s.charCodeAt(i);
    const hasPair =
      c >= 0xd800 &&
      c <= 0xdbff &&
      i + 1 < end &&
      s.charCodeAt(i + 1) >= 0xdc00 &&
      s.charCodeAt(i + 1) <= 0xdfff;
    bytes += utf8CharBytes(c, hasPair);
    if (hasPair) i += 1;
  }
  return bytes;
};

export const jsonStrUtf8Bytes = (s: string): number => {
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

export const updateDigest = (
  d: DigestState,
  s: string,
  start = 0,
  end: number = s.length,
): number => {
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
  const bytes = utf8ByteLen(s, start, end);
  const obs: unknown = Reflect.get(globalThis, "__telar_observe_digest");
  if (typeof obs === "function") Reflect.apply(obs, undefined, [bytes]);
  return bytes;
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
  curLine: string;
  curDigest: DigestState;
  pendingCr: boolean;
  rawLines: RawStagedLine[];
  parsed: ParsedVisibleRow[] | undefined;
  lineCount: number;
  hasVisible: boolean;
  keysReplay: string[];
  keysAlias: string[];
  keysReplayPos: number;
  keysAliasPos: number;
  inSeen: Set<string>;
  inAliases: Map<string, string>;
  inItems: Map<string, ClaudeItemMeta>;
  pendingItemKeys: string[] | undefined;
  itemKeysPos: number;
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
  pendingItemDelta: (readonly [string, ClaudeItemMeta])[];
  itemDeltaPos: number;
  pendingChanges: ConversationItem[] | undefined;
  pullIndex: number;
  pullPos: number;
}

const MAX_STAGED = 64;
const MAX_STAGED_BYTES = 1_048_576;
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
    rawLines: [],
    parsed: undefined,
    lineCount: 0,
    hasVisible: false,
    keysReplay: [],
    keysAlias: [],
    keysReplayPos: 0,
    keysAliasPos: 0,
    inSeen: new Set(),
    inAliases: new Map(),
    inItems: new Map(),
    pendingItemKeys: undefined,
    itemKeysPos: 0,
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
    pendingItemDelta: [],
    itemDeltaPos: 0,
    pendingChanges: undefined,
    pullIndex: 0,
    pullPos: 0,
  };
  STAGED_CHUNKS.set(stageId, st);
  return st;
};

export const dropStagedChunks = (stageIds: readonly string[]): number => {
  let dropped = 0;
  for (const id of stageIds) {
    if (STAGED_CHUNKS.delete(id)) dropped += 1;
  }
  return dropped;
};

export const feedStagedFragment = (st: StagedChunk, fragment: string): number | undefined => {
  const fragBytes = utf8ByteLen(fragment);
  if (st.totalBytes + fragBytes > MAX_STAGED_BYTES) return undefined;
  st.totalBytes += fragBytes;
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

export const takeKeysPage = (st: StagedChunk, maxBytes: number | undefined): ClaudeKeysResult => {
  const cap = maxBytes === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, maxBytes - 192);
  let used = 0;
  const replayKeys: string[] = [];
  const aliasKeys: string[] = [];
  while (st.keysReplayPos < st.keysReplay.length) {
    const k = st.keysReplay[st.keysReplayPos];
    if (k === undefined) break;
    const cost = jsonStrUtf8Bytes(k) + 1;
    if (used + cost > cap) break;
    replayKeys.push(k);
    used += cost;
    st.keysReplayPos += 1;
  }
  while (st.keysReplayPos >= st.keysReplay.length && st.keysAliasPos < st.keysAlias.length) {
    const k = st.keysAlias[st.keysAliasPos];
    if (k === undefined) break;
    const cost = jsonStrUtf8Bytes(k) + 1;
    if (used + cost > cap) break;
    aliasKeys.push(k);
    used += cost;
    st.keysAliasPos += 1;
  }
  const done = st.keysReplayPos >= st.keysReplay.length && st.keysAliasPos >= st.keysAlias.length;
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
  maxBytes: number | undefined,
): { readonly itemKeys: readonly string[]; readonly done: boolean } => {
  const list = st.pendingItemKeys ?? [];
  const cap = maxBytes === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, maxBytes - 128);
  let used = 0;
  const itemKeys: string[] = [];
  while (st.itemKeysPos < list.length) {
    const k = list[st.itemKeysPos];
    if (k === undefined) break;
    const cost = jsonStrUtf8Bytes(k) + 1;
    if (used + cost > cap) break;
    itemKeys.push(k);
    used += cost;
    st.itemKeysPos += 1;
  }
  const done = st.itemKeysPos >= list.length;
  if (done) st.pendingItemKeys = undefined;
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
      const end = sliceUtf8Bounded(body, st.hashPos, rem);
      if (end === st.hashPos && st.hashPos < body.length) return { done: false, hashed };
      if (end > st.hashPos) {
        const doneBytes = updateDigest(st.bodyDigest, body, st.hashPos, end);
        st.hashPos = end;
        hashed += doneBytes;
        rem -= doneBytes;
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

const itemMetaJsonBytes = (key: string, m: ClaudeItemMeta): number =>
  jsonStrUtf8Bytes(key) +
  44 +
  String(m.order).length +
  jsonStrUtf8Bytes(m.hash) +
  jsonStrUtf8Bytes(m.owner);

const inlineItemJsonBytes = (item: ConversationItem): number =>
  56 +
  jsonStrUtf8Bytes(item.id) +
  String(item.order).length +
  String(item.revision).length +
  item.role.length +
  jsonStrUtf8Bytes(item.text);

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
    st.itemDeltaPos < st.pendingItemDelta.length
  ) {
    const pair = st.pendingItemDelta[st.itemDeltaPos];
    if (!pair) break;
    const cost = itemMetaJsonBytes(pair[0], pair[1]);
    if (used + cost > cap) break;
    itemDelta[pair[0]] = pair[1];
    used += cost;
    st.itemDeltaPos += 1;
  }

  const deltaDone =
    st.seenDeltaPos >= st.pendingSeenDelta.length &&
    st.aliasDeltaPos >= st.pendingAliasDelta.length &&
    st.itemDeltaPos >= st.pendingItemDelta.length;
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
  const allChanges = st.pendingChanges ?? [];
  let changesCost = 0;
  for (const c of allChanges) changesCost += inlineItemJsonBytes(c);
  if (allChanges.length === 0 || (maxBytes !== undefined && used + changesCost <= cap)) {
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
    changeCount: allChanges.length,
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
  let rem = Math.max(0, input.maxBytes - 80);
  while (st.pullIndex < st.pendingChanges.length) {
    const item = st.pendingChanges[st.pullIndex];
    if (!item) break;
    const overhead =
      76 +
      String(st.pullIndex).length +
      jsonStrUtf8Bytes(item.id) +
      String(item.order).length +
      String(item.revision).length +
      item.role.length;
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
  return { phase: "pull" as const, done, chunks };
};

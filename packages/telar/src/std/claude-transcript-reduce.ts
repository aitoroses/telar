import type { ConversationItem } from "../conversation.js";
import {
  type AliasHandleTuple,
  type ClaudeChangeChunk,
  type ClaudeItemMeta,
  type CompactAnchor,
  type CompactItemMeta,
  type CompactItemMetaTuple,
  type CompactItemRefTuple,
  type DigestWords,
  type HashAllowance,
  type LocalExtLinkTuple,
  MAX_CHUNK_KEYS,
  MAX_KEY_BYTES,
  REPLAY_DELTA,
  REPLAY_SEEN,
  STAGED_CHUNKS,
  type StagedChunk,
  type StagedParsedRow,
  aliasRef,
  aliasValueRef,
  canonicalHandle,
  decodeTaggedHandle,
  digestWordsEqual,
  encodeTaggedHandle,
  finishDigestWords,
  flushNewPoolEntries,
  handleByteLen,
  internStagedStr,
  newDigest,
  parseDigestHex,
  prefixTagCode,
  prefixTagName,
  roleCode,
  sliceJsonBounded,
  sliceUtf8Bounded,
  splitAnchor,
  updateDigestBounded,
  utf8ByteLen,
  withinStagedBudget,
} from "./claude-transcript-stage.js";

export interface VisibleRow {
  readonly line: number;
  readonly role: ConversationItem["role"];
  readonly primary: string | undefined;
  readonly uuid: string | undefined;
  readonly indexed: boolean;
  readonly blocks: readonly (readonly [number, string])[];
}

export function resolveRowAnchor(
  r: VisibleRow,
  aliases: { get(key: string): string | undefined; set(key: string, value: string): void },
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

const resolveStagedAnchorHandles = (
  st: StagedChunk,
  r: StagedParsedRow,
  aliases: Map<number, number>,
  aliasDelta?: (readonly [number, number])[],
): CompactAnchor | null | undefined => {
  if (r.role !== "assistant") {
    const uH = r.uuidId >= 0 ? canonicalHandle(st, r.uuidId) : internStagedStr(st, "");
    return uH === undefined ? undefined : (["u", uH] as const);
  }
  const uH = r.uuidId >= 0 ? canonicalHandle(st, r.uuidId) : undefined;
  const pH = r.primaryId >= 0 ? canonicalHandle(st, r.primaryId) : undefined;
  const ua = uH === undefined ? undefined : aliases.get(encodeTaggedHandle(1, uH));
  const um = uH === undefined ? undefined : aliases.get(encodeTaggedHandle(2, uH));
  const ma = pH === undefined ? undefined : aliases.get(encodeTaggedHandle(3, pH));
  if (pH !== undefined && um !== undefined && um !== encodeTaggedHandle(0, pH)) return undefined;
  if (ua !== undefined && ma !== undefined && ua !== ma) return undefined;
  const setAlias = (k: number, v: number) => {
    if (aliases.get(k) !== v) {
      aliases.set(k, v);
      aliasDelta?.push([k, v]);
    }
  };
  if (r.blocks.length === 0) {
    if (uH !== undefined && pH !== undefined) {
      const anchorVal = ua ?? ma ?? encodeTaggedHandle(3, pH);
      setAlias(encodeTaggedHandle(1, uH), anchorVal);
      setAlias(encodeTaggedHandle(3, pH), anchorVal);
      setAlias(encodeTaggedHandle(2, uH), encodeTaggedHandle(0, pH));
    }
    return null;
  }
  const anchorVal =
    ua ??
    ma ??
    (pH !== undefined
      ? encodeTaggedHandle(3, pH)
      : uH !== undefined
        ? encodeTaggedHandle(1, uH)
        : undefined);
  if (anchorVal === undefined) return undefined;
  if (uH !== undefined) setAlias(encodeTaggedHandle(1, uH), anchorVal);
  if (pH !== undefined) setAlias(encodeTaggedHandle(3, pH), anchorVal);
  if (uH !== undefined && pH !== undefined)
    setAlias(encodeTaggedHandle(2, uH), encodeTaggedHandle(0, pH));
  const [aTag, aH] = decodeTaggedHandle(anchorVal);
  return [prefixTagName(aTag), aH] as const;
};

const seenInList = (list: readonly DigestWords[], d: DigestWords): boolean => {
  for (const prev of list) {
    if (digestWordsEqual(prev, d)) return true;
  }
  return false;
};

const rowFitsBatch = (
  st: StagedChunk,
  r: StagedParsedRow,
  anchor: CompactAnchor,
  batchKeys: Set<string>,
): readonly string[] | undefined | null => {
  const [prefix, anchorId] = anchor;
  const bodyLen = handleByteLen(st, anchorId);
  if (bodyLen === undefined) return undefined;
  const anchorLen = prefix === "" ? bodyLen : prefix.length + 1 + bodyLen;
  const rc = roleCode(r.role);
  const marginal: string[] = [];
  const rowSet = new Set<string>();
  for (const blk of r.blocks) {
    if (!blk) continue;
    const keyBytes = r.role.length + 1 + anchorLen + 1 + String(blk[0]).length;
    if (keyBytes > MAX_KEY_BYTES) return undefined;
    const ck = `${rc}:${prefix}:${anchorId}:${blk[0]}`;
    if (!batchKeys.has(ck) && !rowSet.has(ck)) {
      rowSet.add(ck);
      marginal.push(ck);
    }
  }
  if (batchKeys.size + marginal.length > MAX_CHUNK_KEYS) return null;
  return marginal;
};

export const planStagedBatch = (
  st: StagedChunk,
  rows: StagedParsedRow[],
  maxChanges?: number,
  maxIncomingBytes?: number,
): (CompactAnchor | undefined)[] | undefined => {
  const tentAliases = new Map(st.inAliases);
  const batchSeen: DigestWords[] = [];
  const batchKeys = new Set<string>();
  const anchors: (CompactAnchor | undefined)[] = [];
  let admittedRows = 0;
  let batchVisibleBlocks = 0;
  let batchIncomingBytes = 0;
  let sealed = false;
  for (const r of rows) {
    if (
      r.replayDigest !== undefined &&
      ((r.replayFlags & REPLAY_SEEN) !== 0 || seenInList(batchSeen, r.replayDigest))
    ) {
      anchors.push(undefined);
      admittedRows += 1;
      continue;
    }
    const rowUpdates: (readonly [number, number])[] = [];
    const probeAliases = new Map(tentAliases);
    const resolved = resolveStagedAnchorHandles(st, r, probeAliases, rowUpdates);
    if (resolved === undefined) return undefined;
    if (resolved === null) {
      for (const [k, v] of rowUpdates) tentAliases.set(k, v);
      if (r.replayDigest !== undefined) batchSeen.push(r.replayDigest);
      anchors.push(undefined);
      admittedRows += 1;
      continue;
    }
    let rowBlocks = 0;
    let rowIncomingBytes = 0;
    for (const blk of r.blocks) {
      if (blk) {
        rowBlocks += 1;
        rowIncomingBytes += blk[2];
      }
    }
    const exceedsChanges =
      maxChanges !== undefined && admittedRows > 0 && batchVisibleBlocks + rowBlocks > maxChanges;
    const exceedsIncoming =
      maxIncomingBytes !== undefined &&
      admittedRows > 0 &&
      batchIncomingBytes + rowIncomingBytes > maxIncomingBytes;
    const marginal =
      exceedsChanges || exceedsIncoming ? null : rowFitsBatch(st, r, resolved, batchKeys);
    if (marginal === undefined) return undefined;
    if (marginal === null) {
      if (admittedRows === 0) return undefined;
      st.admittedLines = r.line - st.line;
      st.parsed = rows.slice(0, admittedRows);
      sealed = true;
      break;
    }
    for (const [k, v] of rowUpdates) tentAliases.set(k, v);
    for (const ck of marginal) batchKeys.add(ck);
    batchVisibleBlocks += rowBlocks;
    batchIncomingBytes += rowIncomingBytes;
    if (r.replayDigest !== undefined) batchSeen.push(r.replayDigest);
    anchors.push(resolved);
    admittedRows += 1;
  }
  if (!sealed) st.admittedLines = st.stageCutAtLine ?? st.lineCount;
  st.planned = true;
  st.keysAlias = [];
  return anchors;
};

const setInItem = (
  staged: StagedChunk,
  groupKey: string,
  slot: number,
  meta: CompactItemMeta,
): boolean => {
  let slotMap = staged.inItems.get(groupKey);
  if (!slotMap) {
    slotMap = new Map();
    staged.inItems.set(groupKey, slotMap);
  }
  if (!slotMap.has(slot)) {
    if (staged.inItemCount >= MAX_CHUNK_KEYS) return false;
    staged.inItemCount += 1;
  }
  slotMap.set(slot, meta);
  return true;
};

const rowAlreadySeenInBatch = (rows: readonly StagedParsedRow[], idx: number, d: DigestWords) => {
  for (let i = 0; i < idx; i += 1) {
    const prev = rows[i]?.replayDigest;
    if (prev && digestWordsEqual(prev, d)) return true;
  }
  return false;
};

export const stepStagedReduce = (
  staged: StagedChunk,
  rows: readonly StagedParsedRow[],
  startNextOrder: number,
  hashCap: number,
): { readonly status: "pending" | "done" | "failed"; readonly hashed: number } => {
  if (!staged.reduceStarted) {
    staged.reduceStarted = true;
    staged.reduceNextOrder = startNextOrder;
    staged.hashRow = 0;
    staged.hashBlock = 0;
    staged.hashPos = 0;
    staged.bodyDigest = newDigest();
    staged.reduceRowReady = false;
  }
  const allow: HashAllowance = { remaining: Math.max(0, hashCap), used: 0 };
  while (staged.hashRow < rows.length) {
    const r = rows[staged.hashRow];
    if (!r) break;
    if (!staged.reduceRowReady) {
      if (r.replayDigest !== undefined) {
        if (
          (r.replayFlags & REPLAY_SEEN) !== 0 ||
          rowAlreadySeenInBatch(rows, staged.hashRow, r.replayDigest)
        ) {
          staged.reduceRowSkipped = true;
          staged.reduceRowReady = true;
        } else {
          r.replayFlags |= REPLAY_DELTA;
          staged.reduceRowSkipped = false;
        }
      } else {
        staged.reduceRowSkipped = false;
      }
      if (!staged.reduceRowSkipped) {
        const resolved = resolveStagedAnchorHandles(
          staged,
          r,
          staged.inAliases,
          staged.pendingAliasDelta,
        );
        if (resolved === undefined) return { status: "failed", hashed: allow.used };
        if (r.blocks.length === 0 || resolved === null) {
          staged.reduceRowSkipped = true;
        } else {
          const ownerId =
            r.uuidId >= 0 ? canonicalHandle(staged, r.uuidId) : internStagedStr(staged, "");
          if (ownerId === undefined) return { status: "failed", hashed: allow.used };
          staged.reduceRowAnchor = resolved;
          staged.reduceRowOwnerId = ownerId;
        }
        staged.reduceRowReady = true;
      }
      if (staged.hashRow + 1 === rows.length) {
        staged.inAliases.clear();
      }
      if (!withinStagedBudget(staged)) return { status: "failed", hashed: allow.used };
    }
    if (staged.reduceRowSkipped || staged.hashBlock >= r.blocks.length) {
      staged.hashRow += 1;
      staged.hashBlock = 0;
      staged.hashPos = 0;
      staged.bodyDigest = newDigest();
      staged.reduceRowReady = false;
      staged.reduceRowAnchor = undefined;
      continue;
    }
    const blk = r.blocks[staged.hashBlock];
    if (!blk) {
      staged.hashBlock += 1;
      staged.hashPos = 0;
      staged.bodyDigest = newDigest();
      continue;
    }
    const [slot, body, bodyBytes, bodySpan] = blk;
    let hash: DigestWords;
    if (bodySpan !== undefined) {
      hash = bodySpan.digest;
    } else {
      if (staged.hashPos < body.length) {
        if (allow.remaining === 0) return { status: "pending", hashed: allow.used };
        const end = sliceUtf8Bounded(body, staged.hashPos, allow.remaining);
        if (end === staged.hashPos) return { status: "pending", hashed: allow.used };
        const doneBytes = updateDigestBounded(staged.bodyDigest, body, staged.hashPos, end, allow);
        if (doneBytes === undefined) return { status: "pending", hashed: allow.used };
        staged.hashPos = end;
        if (staged.hashPos < body.length) return { status: "pending", hashed: allow.used };
      }
      hash = finishDigestWords(staged.bodyDigest);
      staged.bodyDigest = newDigest();
      staged.hashPos = 0;
    }
    const anchor = staged.reduceRowAnchor;
    if (!anchor) return { status: "failed", hashed: allow.used };
    const [anchorPrefix, anchorIdx] = anchor;
    const bodyLen = handleByteLen(staged, anchorIdx);
    if (bodyLen === undefined) return { status: "failed", hashed: allow.used };
    const anchorLen = anchorPrefix === "" ? bodyLen : anchorPrefix.length + 1 + bodyLen;
    const fullIdLen = r.role.length + 1 + anchorLen + 1 + String(slot).length;
    if (fullIdLen > MAX_KEY_BYTES) return { status: "failed", hashed: allow.used };
    const groupKey = `${roleCode(r.role)}:${anchorPrefix}:${anchorIdx}`;
    const slotMap = staged.inItems.get(groupKey);
    const was = slotMap?.get(slot);
    if (was && was.ownerId !== staged.reduceRowOwnerId && !r.indexed) {
      return { status: "failed", hashed: allow.used };
    }
    r.blocks[staged.hashBlock] = undefined;
    if (staged.hashRow + 1 >= rows.length && slotMap?.delete(slot)) {
      staged.inItemCount -= 1;
      if (slotMap.size === 0) staged.inItems.delete(groupKey);
    }
    if (!was || !digestWordsEqual(was.hash, hash)) {
      const order = was ? was.order : staged.reduceNextOrder++;
      if (staged.hashRow + 1 < rows.length) {
        if (!setInItem(staged, groupKey, slot, { order, hash, ownerId: staged.reduceRowOwnerId }))
          return { status: "failed", hashed: allow.used };
      }
      if (rows.length > 1) {
        const changeKey = `${groupKey}:${slot}`;
        const prevIdx = staged.latestChangeIdx.get(changeKey);
        if (prevIdx !== undefined) {
          const prevRef = staged.reducedChanges[prevIdx];
          if (prevRef) prevRef.hash = undefined;
        }
        staged.latestChangeIdx.set(changeKey, staged.reducedChanges.length);
      }
      staged.reducedChanges.push({
        anchorPrefix,
        anchorIdx,
        role: r.role,
        slot,
        order,
        revision: r.line,
        hash,
        ownerId: staged.reduceRowOwnerId,
        text: body,
        textBytes: bodyBytes,
        ...(bodySpan !== undefined
          ? {
              rawStart: bodySpan.rawStart,
              rawLen: bodySpan.rawLen,
              escapedBytes: bodySpan.escapedBytes,
            }
          : {}),
      });
      if (!withinStagedBudget(staged)) return { status: "failed", hashed: allow.used };
    }
    staged.hashBlock += 1;
  }
  const seenDigests: DigestWords[] = [];
  for (const r of rows) {
    if (r.replayDigest !== undefined && (r.replayFlags & REPLAY_DELTA) !== 0) {
      seenDigests.push(r.replayDigest);
    }
    r.replayDigest = undefined;
  }
  staged.pendingSeenDigests = seenDigests;
  return { status: "done", hashed: allow.used };
};

export const addStagedSeenAndAliases = (
  staged: StagedChunk,
  seen: readonly string[],
  aliases: Readonly<Record<string, string>>,
  aliasHandles?: readonly AliasHandleTuple[],
  localExtLinks?: readonly LocalExtLinkTuple[],
): boolean => {
  const rows = staged.parsed ?? [];
  for (const k of seen) {
    if (utf8ByteLen(k) > MAX_KEY_BYTES) return false;
    const words = parseDigestHex(k);
    if (!words) continue;
    for (const r of rows) {
      if (r.replayDigest && digestWordsEqual(r.replayDigest, words)) r.replayFlags |= REPLAY_SEEN;
    }
  }
  if (localExtLinks) {
    staged.useCompactAliases = true;
    for (const [aliasKeyIdx, extHandle] of localExtLinks) {
      const ref = staged.keysAlias[aliasKeyIdx];
      if (!ref || extHandle >= 0) return false;
      staged.localToExt.set(ref[1], extHandle);
      const localStr = staged.strPool[ref[1]];
      if (localStr !== undefined && !staged.extByteLens.has(extHandle)) {
        staged.extByteLens.set(extHandle, utf8ByteLen(localStr));
      }
    }
  }
  if (aliasHandles) {
    staged.useCompactAliases = true;
    for (const [aliasKeyIdx, valPrefix, extHandle, valBytes] of aliasHandles) {
      const ref = staged.keysAlias[aliasKeyIdx];
      if (!ref || extHandle >= 0 || valBytes > MAX_KEY_BYTES) return false;
      const keyTag = prefixTagCode(ref[0]);
      const valTag = prefixTagCode(valPrefix);
      if (keyTag === 0) return false;
      const keyHandle = canonicalHandle(staged, ref[1]);
      const k = encodeTaggedHandle(keyTag, keyHandle);
      const v = encodeTaggedHandle(valTag, extHandle);
      if (!staged.inAliases.has(k) && staged.inAliases.size >= MAX_CHUNK_KEYS) return false;
      staged.extByteLens.set(extHandle, valBytes);
      staged.inAliases.set(k, v);
    }
  }
  for (const [k, v] of Object.entries(aliases)) {
    const kb = utf8ByteLen(k);
    const vb = utf8ByteLen(v);
    if (kb > MAX_KEY_BYTES || vb > MAX_KEY_BYTES) return false;
    const key = aliasRef(staged, k, true);
    const value = aliasValueRef(staged, v);
    if (key === undefined || value === undefined) return false;
    if (!staged.inAliases.has(key) && staged.inAliases.size >= MAX_CHUNK_KEYS) return false;
    staged.inAliases.set(key, value);
  }
  return withinStagedBudget(staged);
};

export const addStagedItems = (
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
    const rc = role === "user" ? "u" : role === "assistant" ? "a" : "";
    if (rc === "") return false;
    const [prefix, body] = splitAnchor(k.slice(first + 1, last));
    const slot = Number(k.slice(last + 1));
    if (!Number.isSafeInteger(slot) || slot < 0) return false;
    const hash = parseDigestHex(v.hash);
    if (!hash) return false;
    const anchorId = internStagedStr(staged, body);
    const ownerId = internStagedStr(staged, v.owner);
    if (anchorId === undefined || ownerId === undefined) return false;
    const cAnchor = canonicalHandle(staged, anchorId);
    const cOwner = canonicalHandle(staged, ownerId);
    if (
      !setInItem(staged, `${rc}:${prefix}:${cAnchor}`, slot, {
        order: v.order,
        hash,
        ownerId: cOwner,
      })
    )
      return false;
  }
  return withinStagedBudget(staged);
};

export const addStagedCompactItems = (
  staged: StagedChunk,
  ownerPool: readonly string[] | undefined,
  itemMeta: readonly CompactItemMetaTuple[] | undefined,
): boolean => {
  if (!itemMeta || itemMeta.length === 0) return true;
  const pool = ownerPool ?? [];
  const ownerIds: number[] = [];
  for (const owner of pool) {
    if (utf8ByteLen(owner) > MAX_KEY_BYTES) return false;
    const id = internStagedStr(staged, owner);
    if (id === undefined) return false;
    ownerIds.push(canonicalHandle(staged, id));
  }
  for (const [rc, prefix, anchorIdx, slot, order, hashHex, ownerPoolIdx] of itemMeta) {
    const anchorOk =
      anchorIdx < 0
        ? staged.extByteLens.has(anchorIdx)
        : anchorIdx >= 0 && anchorIdx < staged.strPool.length;
    if (!anchorOk) return false;
    const ownerId = ownerPoolIdx < 0 ? ownerPoolIdx : ownerIds[ownerPoolIdx];
    const hash = parseDigestHex(hashHex);
    if (ownerId === undefined || !hash) return false;
    if (!setInItem(staged, `${rc}:${prefix}:${anchorIdx}`, slot, { order, hash, ownerId }))
      return false;
  }
  return withinStagedBudget(staged);
};

export const takeItemKeysPage = (
  st: StagedChunk,
  rows: readonly StagedParsedRow[],
  maxBytes: number | undefined,
):
  | {
      readonly itemKeys: readonly string[];
      readonly itemPool: readonly string[];
      readonly itemPoolPos?: readonly number[] | undefined;
      readonly itemRefs: readonly CompactItemRefTuple[];
      readonly admittedLines: number;
      readonly done: boolean;
    }
  | undefined => {
  const anchors = st.itemAnchors;
  if (!anchors)
    return {
      itemKeys: [],
      itemPool: [],
      itemRefs: [],
      admittedLines: st.admittedLines,
      done: true,
    };
  const cap = maxBytes === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, maxBytes - 192);
  const usedRef = { used: 0 };
  const poolOut = flushNewPoolEntries(st, cap, usedRef);
  const itemRefs: CompactItemRefTuple[] = [];
  const refCap = st.rangeMode && maxBytes !== undefined ? 128 : Number.MAX_SAFE_INTEGER;
  if (poolOut.done) {
    while (st.itemRowPos < rows.length && itemRefs.length < refCap) {
      const r = rows[st.itemRowPos];
      const anchor = anchors[st.itemRowPos];
      if (!r || !anchor) {
        st.itemRowPos += 1;
        st.itemBlkPos = 0;
        continue;
      }
      const [prefix, anchorId] = anchor;
      const bodyLen = handleByteLen(st, anchorId);
      if (bodyLen === undefined || (prefix === "" && bodyLen === 0)) {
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
      const anchorLen = prefix === "" ? bodyLen : prefix.length + 1 + bodyLen;
      const keyBytes = r.role.length + 1 + anchorLen + 1 + String(blk[0]).length;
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
  return {
    itemKeys: [],
    itemPool: poolOut.entries,
    ...(st.rangeMode ? { itemPoolPos: poolOut.pos } : {}),
    itemRefs,
    admittedLines: st.admittedLines,
    done,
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
      (st.pullPos === 0 ? 144 : 120) +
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
      ...(st.pullPos === 0 && !complete ? { textBytes: ref.textBytes } : {}),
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

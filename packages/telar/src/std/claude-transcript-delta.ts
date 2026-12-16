import type { ConversationItem } from "../conversation.js";
import type { LineScanner } from "./claude-transcript-scan.js";
import {
  type ChangeRefTuple,
  type ClaudeItemMeta,
  type CompactAliasDeltaTuple,
  type CompactItemMetaTuple,
  type HashAllowance,
  MAX_CHUNK_KEYS,
  MAX_STAGED_BYTES,
  type ReducedChangeRef,
  STAGED_CHUNKS,
  type StagedChunk,
  decodeTaggedHandle,
  expandAlias,
  finishDigestWords,
  flushNewPoolEntries,
  formatAnchor,
  formatDigestWords,
  internStagedStr,
  jsonStrUtf8Bytes,
  measureStagedChunkBytes,
  newDigest,
  notifyStageRetainedObserver,
  prefixTagName,
  roleCode,
  updateDigestBounded,
  utf8ByteLen,
  withinStagedBudget,
} from "./claude-transcript-stage.js";

const extraInternBytes = (
  st: StagedChunk,
  uuid: string | undefined,
  primary: string | undefined,
): number => {
  let add = 0;
  if (uuid !== undefined && !st.strIds.has(uuid)) add += utf8ByteLen(uuid);
  if (primary !== undefined && primary !== uuid && !st.strIds.has(primary))
    add += utf8ByteLen(primary);
  return add;
};

const enterStageCut = (st: StagedChunk, scanner: LineScanner, nextBytePos: number): void => {
  st.stageCutAtLine = st.lineCount;
  st.stageCutTailHasBytes = true;
  st.handoffBytes = 0;
  scanner.reset(nextBytePos, 0);
  st.curDigest = newDigest();
  st.pendingCr = false;
  notifyStageRetainedObserver();
};

const countCutFragmentLines = (st: StagedChunk, fragment: string, start: number): void => {
  let pos = start;
  while (pos < fragment.length) {
    const lf = fragment.indexOf("\n", pos);
    if (lf === -1) {
      if (fragment.length > pos) st.stageCutTailHasBytes = true;
      return;
    }
    st.lineCount += 1;
    st.stageCutTailHasBytes = false;
    pos = lf + 1;
  }
};

export const finishScannedLine = (st: StagedChunk, nextBytePos: number): boolean => {
  const scanner = st.scanner;
  if (!scanner) return false;
  notifyStageRetainedObserver();
  const words = finishDigestWords(st.curDigest);
  const parsed = scanner.finish(st.line + st.lineCount);
  const ownedBytes = parsed ? parsed.blocks.length * 48 + (parsed.blocks.length > 0 ? 16 : 0) : 0;
  st.handoffBytes = ownedBytes;
  const nextBudget = Math.max(
    0,
    MAX_STAGED_BYTES - (measureStagedChunkBytes(st) - scanner.retainedBytes()),
  );
  scanner.reset(nextBytePos, nextBudget);
  st.curDigest = newDigest();
  if (parsed === null) {
    st.handoffBytes = 0;
    return false;
  }
  if (!parsed) {
    st.lineCount += 1;
    st.handoffBytes = 0;
    return true;
  }
  const extra = extraInternBytes(st, parsed.uuid, parsed.primary);
  if (measureStagedChunkBytes(st) + extra > MAX_STAGED_BYTES) {
    st.handoffBytes = 0;
    if (st.lineCount > 0) {
      st.stageCutAtLine = st.lineCount;
      st.stageCutTailHasBytes = false;
      st.lineCount += 1;
      scanner.reset(nextBytePos, 0);
      notifyStageRetainedObserver();
      return true;
    }
    return false;
  }
  st.lineCount += 1;
  const uuidId = parsed.uuid === undefined ? -1 : internStagedStr(st, parsed.uuid, parsed.uuidPos);
  const primaryId =
    parsed.primary === undefined ? -1 : internStagedStr(st, parsed.primary, parsed.primaryPos);
  st.handoffBytes = 0;
  if (uuidId === undefined || primaryId === undefined) return false;
  st.pendingRows.push({
    line: parsed.line,
    role: parsed.role,
    uuidId,
    primaryId,
    indexed: parsed.indexed,
    blocks: parsed.blocks,
    replayDigest: parsed.blocks.length > 0 ? words : undefined,
    replayFlags: 0,
  });
  scanner.setBudget(
    Math.max(0, MAX_STAGED_BYTES - (measureStagedChunkBytes(st) - scanner.retainedBytes())),
  );
  notifyStageRetainedObserver();
  return withinStagedBudget(st);
};

const feedScanPiece = (
  st: StagedChunk,
  scanner: LineScanner,
  piece: string,
  allow: HashAllowance,
): boolean => {
  const size = updateDigestBounded(st.curDigest, piece, 0, piece.length, allow);
  if (size === undefined) return false;
  return scanner.feed(piece, allow);
};

export const feedScannedFragment = (
  st: StagedChunk,
  fragment: string,
  hashCap?: number,
): number | undefined => {
  const scanner = st.scanner;
  if (!scanner) return undefined;
  const fragBytes = utf8ByteLen(fragment);
  if (st.totalBytes + fragBytes > MAX_STAGED_BYTES) return undefined;
  st.totalBytes += fragBytes;
  if (st.stageCutAtLine !== undefined) {
    countCutFragmentLines(st, fragment, 0);
    return 0;
  }
  scanner.setBudget(
    Math.max(0, MAX_STAGED_BYTES - (measureStagedChunkBytes(st) - scanner.retainedBytes())),
  );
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
          if (!feedScanPiece(st, scanner, "\r", allow)) {
            if (scanner.isBudgetExhausted() && st.lineCount > 0) {
              enterStageCut(st, scanner, scanner.currentBytePos());
              countCutFragmentLines(st, fragment, segStart);
              return allow.used;
            }
            return undefined;
          }
          st.pendingCr = false;
        }
        const piece = fragment.slice(segStart, next);
        if (!feedScanPiece(st, scanner, piece, allow)) {
          if (scanner.isBudgetExhausted() && st.lineCount > 0) {
            enterStageCut(st, scanner, scanner.currentBytePos());
            countCutFragmentLines(st, fragment, segStart);
            return allow.used;
          }
          return undefined;
        }
      }
      const nextByte = scanner.currentBytePos() + (st.pendingCr ? 2 : 1);
      st.pendingCr = false;
      if (!finishScannedLine(st, nextByte)) return undefined;
      segStart = next + 1;
      if (st.stageCutAtLine !== undefined) {
        countCutFragmentLines(st, fragment, segStart);
        return allow.used;
      }
      continue;
    }
    if (st.pendingCr) {
      if (!feedScanPiece(st, scanner, "\r", allow)) {
        if (scanner.isBudgetExhausted() && st.lineCount > 0) {
          enterStageCut(st, scanner, scanner.currentBytePos());
          countCutFragmentLines(st, fragment, segStart);
          return allow.used;
        }
        return undefined;
      }
      st.pendingCr = false;
    }
    if (next > segStart) {
      const piece = fragment.slice(segStart, next);
      if (!feedScanPiece(st, scanner, piece, allow)) {
        if (scanner.isBudgetExhausted() && st.lineCount > 0) {
          enterStageCut(st, scanner, scanner.currentBytePos());
          countCutFragmentLines(st, fragment, segStart);
          return allow.used;
        }
        return undefined;
      }
    }
    st.pendingCr = true;
    segStart = next + 1;
  }
  if (fragment.length > segStart) {
    if (st.pendingCr) {
      if (!feedScanPiece(st, scanner, "\r", allow)) {
        if (scanner.isBudgetExhausted() && st.lineCount > 0) {
          enterStageCut(st, scanner, scanner.currentBytePos());
          return allow.used;
        }
        return undefined;
      }
      st.pendingCr = false;
    }
    const piece = fragment.slice(segStart);
    if (!feedScanPiece(st, scanner, piece, allow)) {
      if (scanner.isBudgetExhausted() && st.lineCount > 0) {
        enterStageCut(st, scanner, scanner.currentBytePos());
        return allow.used;
      }
      return undefined;
    }
  }
  if (!withinStagedBudget(st)) return undefined;
  return allow.used;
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
      readonly aliasDeltaCompact: readonly CompactAliasDeltaTuple[];
      readonly itemDelta: Readonly<Record<string, ClaudeItemMeta>>;
      readonly deltaPool: readonly string[];
      readonly deltaPoolPos?: readonly number[] | undefined;
      readonly itemDeltaCompact: readonly CompactItemMetaTuple[];
      readonly changeRefs?: readonly ChangeRefTuple[] | undefined;
    }
  | {
      readonly phase: "reduce";
      readonly done: true;
      readonly hashedBytes: number;
      readonly line: number;
      readonly nextOrder: number;
      readonly seenDelta: readonly string[];
      readonly aliasDelta: Readonly<Record<string, string>>;
      readonly aliasDeltaCompact: readonly CompactAliasDeltaTuple[];
      readonly itemDelta: Readonly<Record<string, ClaudeItemMeta>>;
      readonly deltaPool: readonly string[];
      readonly deltaPoolPos?: readonly number[] | undefined;
      readonly itemDeltaCompact: readonly CompactItemMetaTuple[];
      readonly changes: readonly ConversationItem[];
      readonly changeRefs?: readonly ChangeRefTuple[] | undefined;
      readonly changeCount: number;
      readonly changeBytes: number;
      readonly incomingBytes: number;
    };

export const takeReduceDeltaPage = (
  stageId: string,
  st: StagedChunk,
  hashedBytes: number,
  maxBytes: number | undefined,
  maxChanges?: number,
  maxChangeBytes?: number,
  maxIncomingBytes?: number,
  inlineChanges?: boolean,
): ClaudeReduceDeltaPage => {
  const cap = maxBytes === undefined ? Number.MAX_SAFE_INTEGER : Math.max(0, maxBytes - 320);
  const usedRef = { used: 0 };
  const seenDelta: string[] = [];
  const aliasDelta: Record<string, string> = {};
  const aliasDeltaCompact: CompactAliasDeltaTuple[] = [];
  const itemDelta: Record<string, ClaudeItemMeta> = {};
  const itemDeltaCompact: CompactItemMetaTuple[] = [];
  const poolOut = flushNewPoolEntries(st, cap, usedRef);

  if (poolOut.done) {
    while (st.seenDeltaPos < st.pendingSeenDigests.length) {
      const d = st.pendingSeenDigests[st.seenDeltaPos];
      if (d === undefined) break;
      const cost = 35;
      if (usedRef.used + cost > cap) break;
      seenDelta.push(formatDigestWords(d));
      usedRef.used += cost;
      st.seenDeltaPos += 1;
    }
    while (
      st.seenDeltaPos >= st.pendingSeenDigests.length &&
      st.aliasDeltaPos < st.pendingAliasDelta.length
    ) {
      const pair = st.pendingAliasDelta[st.aliasDeltaPos];
      if (!pair) break;
      const [kt, kh] = decodeTaggedHandle(pair[0]);
      const [vt, vh] = decodeTaggedHandle(pair[1]);
      if (st.useCompactAliases || kh < 0 || vh < 0) {
        const tuple: CompactAliasDeltaTuple = [prefixTagName(kt), kh, prefixTagName(vt), vh];
        const cost = 16 + String(kh).length + String(vh).length;
        if (usedRef.used + cost > cap) break;
        aliasDeltaCompact.push(tuple);
        usedRef.used += cost;
      } else {
        const key = expandAlias(st, pair[0]);
        const value = expandAlias(st, pair[1]);
        const cost = jsonStrUtf8Bytes(key) + jsonStrUtf8Bytes(value) + 2;
        if (usedRef.used + cost > cap) break;
        aliasDelta[key] = value;
        usedRef.used += cost;
      }
      st.aliasDeltaPos += 1;
    }
    const tupleCap = st.rangeMode && maxBytes !== undefined ? 64 : Number.MAX_SAFE_INTEGER;
    while (
      st.seenDeltaPos >= st.pendingSeenDigests.length &&
      st.aliasDeltaPos >= st.pendingAliasDelta.length &&
      st.itemDeltaPos < st.reducedChanges.length &&
      itemDeltaCompact.length < tupleCap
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

  const changeRefs: ChangeRefTuple[] = [];
  if (
    st.rangeMode &&
    poolOut.done &&
    st.seenDeltaPos >= st.pendingSeenDigests.length &&
    st.aliasDeltaPos >= st.pendingAliasDelta.length &&
    st.itemDeltaPos >= st.reducedChanges.length
  ) {
    const refCap = maxBytes !== undefined ? 64 : Number.MAX_SAFE_INTEGER;
    while (st.changeRefPos < st.reducedChanges.length && changeRefs.length < refCap) {
      const ref = st.reducedChanges[st.changeRefPos];
      if (!ref || ref.rawStart === undefined || ref.rawLen === undefined) {
        st.changeRefPos += 1;
        continue;
      }
      const tuple: ChangeRefTuple = [
        ref.order,
        ref.revision,
        roleCode(ref.role),
        ref.anchorPrefix,
        ref.anchorIdx,
        ref.slot,
        ref.rawStart,
        ref.rawLen,
        ref.escapedBytes ?? 2,
        ref.ownerId,
      ];
      const cost = 48 + String(ref.rawStart).length + String(ref.rawLen).length;
      if (usedRef.used + cost > cap && changeRefs.length > 0) break;
      changeRefs.push(tuple);
      usedRef.used += cost;
      st.changeRefPos += 1;
    }
  }
  const deltaDone =
    poolOut.done &&
    st.seenDeltaPos >= st.pendingSeenDigests.length &&
    st.aliasDeltaPos >= st.pendingAliasDelta.length &&
    st.itemDeltaPos >= st.reducedChanges.length &&
    (!st.rangeMode || st.changeRefPos >= st.reducedChanges.length);
  if (!deltaDone) {
    return {
      phase: "reduce" as const,
      done: false as const,
      hashedBytes,
      seenDelta,
      aliasDelta,
      aliasDeltaCompact,
      itemDelta,
      deltaPool: poolOut.entries,
      ...(st.rangeMode ? { deltaPoolPos: poolOut.pos, changeRefs } : {}),
      itemDeltaCompact,
    };
  }
  st.pendingSeenDigests = [];
  st.pendingAliasDelta = [];
  const totalChanges = st.reducedChanges.length;
  let totalIncomingBytes = 0;
  for (const ref of st.reducedChanges) {
    if (ref) totalIncomingBytes += ref.textBytes;
  }
  let totalChangeBytes = 0;
  if (maxChangeBytes !== undefined && totalChanges <= (maxChanges ?? MAX_CHUNK_KEYS)) {
    const seenOrders = new Set<number>();
    for (let i = st.reducedChanges.length - 1; i >= 0; i--) {
      const ref = st.reducedChanges[i];
      if (!ref || seenOrders.has(ref.order)) continue;
      seenOrders.add(ref.order);
      totalChangeBytes +=
        46 +
        ref.role.length +
        String(ref.order).length +
        String(ref.revision).length +
        (ref.escapedBytes ?? jsonStrUtf8Bytes(ref.text));
    }
  }
  if (st.rangeMode) {
    STAGED_CHUNKS.delete(stageId);
    return {
      phase: "reduce" as const,
      done: true as const,
      hashedBytes,
      line: st.resultLine,
      nextOrder: st.resultNextOrder,
      seenDelta,
      aliasDelta,
      aliasDeltaCompact,
      itemDelta,
      deltaPool: poolOut.entries,
      deltaPoolPos: poolOut.pos,
      itemDeltaCompact,
      changes: [] as readonly ConversationItem[],
      changeRefs,
      changeCount: totalChanges,
      changeBytes: totalChangeBytes,
      incomingBytes: totalIncomingBytes,
    };
  }
  const overChanges = maxChanges !== undefined && totalChanges > maxChanges;
  const overBytes = maxChangeBytes !== undefined && totalChangeBytes > maxChangeBytes;
  const overIncoming = maxIncomingBytes !== undefined && totalIncomingBytes > maxIncomingBytes;
  let changesCost = 0;
  let canInline =
    inlineChanges !== false &&
    !overChanges &&
    !overBytes &&
    !overIncoming &&
    (totalChanges === 0 || maxBytes !== undefined);
  if (canInline && totalChanges > 0) {
    for (const ref of st.reducedChanges) {
      if (!ref) continue;
      if (ref.anchorIdx < 0) {
        canInline = false;
        break;
      }
      const id = changeRefId(st.strPool, ref);
      changesCost += inlineChangeJsonBytes(id, ref);
      if (
        usedRef.used + changesCost > cap ||
        (maxChangeBytes !== undefined && changesCost > maxChangeBytes)
      ) {
        canInline = false;
        break;
      }
    }
  }
  if ((totalChanges === 0 || canInline) && !overChanges && !overBytes && !overIncoming) {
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
      aliasDeltaCompact,
      itemDelta,
      deltaPool: poolOut.entries,
      itemDeltaCompact,
      changes: allChanges,
      changeCount: allChanges.length,
      changeBytes: totalChangeBytes,
      incomingBytes: totalIncomingBytes,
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
    aliasDeltaCompact,
    itemDelta,
    deltaPool: poolOut.entries,
    itemDeltaCompact,
    changes: [] as readonly ConversationItem[],
    changeCount: totalChanges,
    changeBytes: totalChangeBytes,
    incomingBytes: totalIncomingBytes,
  };
};

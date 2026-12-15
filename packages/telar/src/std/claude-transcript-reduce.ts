import type { ConversationItem } from "../conversation.js";
import {
  type ClaudeItemMeta,
  type CompactAnchor,
  type CompactItemMeta,
  type CompactItemMetaTuple,
  type HashAllowance,
  MAX_CHUNK_KEYS,
  MAX_KEY_BYTES,
  type StagedChunk,
  type StagedParsedRow,
  aliasRef,
  aliasValueRef,
  expandAlias,
  digestWordsEqual,
  finishDigestWords,
  formatAnchor,
  internStagedStr,
  newDigest,
  parseDigestHex,
  roleCode,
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

const resolveStagedRowAnchor = (
  st: StagedChunk,
  r: StagedParsedRow,
  aliases: Map<number, number>,
  aliasDelta?: (readonly [number, number])[],
): string | undefined => {
  const uuid = r.uuidId >= 0 ? st.strPool[r.uuidId] : undefined;
  const primary = r.primaryId >= 0 ? st.strPool[r.primaryId] : undefined;
  let failed = false;
  const table = {
    get(key: string) {
      const k = aliasRef(st, key, false);
      const ref = k === undefined ? undefined : aliases.get(k);
      return ref === undefined ? undefined : expandAlias(st, ref);
    },
    set(key: string, value: string) {
      const k = aliasRef(st, key, true);
      const v = aliasValueRef(st, value);
      if (k === undefined || v === undefined) {
        failed = true;
        return;
      }
      aliases.set(k, v);
      aliasDelta?.push([k, v]);
    },
  };
  const out = resolveRowAnchor(
    {
      line: r.line,
      role: r.role,
      uuid,
      primary,
      indexed: r.indexed,
      blocks: r.blocks.length > 0 ? [[0, ""]] : [],
    },
    table,
  );
  return failed ? undefined : out;
};

export const collectStagedItemAnchors = (
  st: StagedChunk,
  rows: readonly StagedParsedRow[],
  seen: Set<string>,
  aliases: Map<number, number>,
): (CompactAnchor | undefined)[] | undefined => {
  const anchors: (CompactAnchor | undefined)[] = [];
  for (const r of rows) {
    if (r.replayKey !== undefined) {
      if (seen.has(r.replayKey)) {
        anchors.push(undefined);
        continue;
      }
      seen.add(r.replayKey);
    }
    const native = resolveStagedRowAnchor(st, r, aliases);
    if (native === undefined) return undefined;
    if (native === "") {
      anchors.push(undefined);
      continue;
    }
    const [prefix, body] = splitAnchor(native);
    const id = internStagedStr(st, body);
    if (id === undefined) return undefined;
    anchors.push([prefix, id]);
  }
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
      const key = r.replayKey;
      r.replayKey = undefined;
      if (key !== undefined) {
        if (staged.inSeen.has(key)) {
          staged.reduceRowSkipped = true;
          staged.reduceRowReady = true;
        } else {
          if (staged.hashRow + 1 < rows.length) staged.inSeen.add(key);
          staged.pendingSeenDelta.push(key);
          staged.reduceRowSkipped = false;
        }
      } else {
        staged.reduceRowSkipped = false;
      }
      if (!staged.reduceRowSkipped) {
        const native = resolveStagedRowAnchor(
          staged,
          r,
          staged.inAliases,
          staged.pendingAliasDelta,
        );
        if (native === undefined) return { status: "failed", hashed: allow.used };
        if (r.blocks.length === 0 || native === "") {
          staged.reduceRowSkipped = true;
        } else {
          const [prefix, body] = splitAnchor(native);
          const anchorIdx = internStagedStr(staged, body);
          const ownerStr = r.uuidId >= 0 ? (staged.strPool[r.uuidId] ?? "") : "";
          const ownerId = r.uuidId >= 0 ? r.uuidId : internStagedStr(staged, ownerStr);
          if (anchorIdx === undefined || ownerId === undefined) {
            return { status: "failed", hashed: allow.used };
          }
          staged.reduceRowAnchor = [prefix, anchorIdx];
          staged.reduceRowOwnerId = ownerId;
        }
        staged.reduceRowReady = true;
      }
      if (staged.hashRow + 1 === rows.length) {
        staged.inSeen.clear();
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
    const [slot, body, bodyBytes] = blk;
    if (staged.hashPos < body.length) {
      if (allow.remaining === 0) return { status: "pending", hashed: allow.used };
      const end = sliceUtf8Bounded(body, staged.hashPos, allow.remaining);
      if (end === staged.hashPos) return { status: "pending", hashed: allow.used };
      const doneBytes = updateDigestBounded(staged.bodyDigest, body, staged.hashPos, end, allow);
      if (doneBytes === undefined) return { status: "pending", hashed: allow.used };
      staged.hashPos = end;
      if (staged.hashPos < body.length) return { status: "pending", hashed: allow.used };
    }
    const hash = finishDigestWords(staged.bodyDigest);
    staged.bodyDigest = newDigest();
    staged.hashPos = 0;
    const anchor = staged.reduceRowAnchor;
    if (!anchor) return { status: "failed", hashed: allow.used };
    const [anchorPrefix, anchorIdx] = anchor;
    const anchorBody = staged.strPool[anchorIdx] ?? "";
    const fullId = `${r.role}:${formatAnchor(anchorPrefix, anchorBody)}:${slot}`;
    if (utf8ByteLen(fullId) > MAX_KEY_BYTES) return { status: "failed", hashed: allow.used };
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
        setInItem(staged, groupKey, slot, { order, hash, ownerId: staged.reduceRowOwnerId });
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
      });
      if (!withinStagedBudget(staged)) return { status: "failed", hashed: allow.used };
    }
    staged.hashBlock += 1;
  }
  return { status: "done", hashed: allow.used };
};

export const addStagedSeenAndAliases = (
  staged: StagedChunk,
  seen: readonly string[],
  aliases: Readonly<Record<string, string>>,
): boolean => {
  for (const k of seen) {
    if (utf8ByteLen(k) > MAX_KEY_BYTES) return false;
    if (!staged.inSeen.has(k)) {
      if (staged.inSeen.size >= MAX_CHUNK_KEYS) return false;
      staged.inSeen.add(k);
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
    if (!setInItem(staged, `${rc}:${prefix}:${anchorId}`, slot, { order: v.order, hash, ownerId }))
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
    ownerIds.push(id);
  }
  for (const [rc, prefix, anchorIdx, slot, order, hashHex, ownerPoolIdx] of itemMeta) {
    if (anchorIdx < 0 || anchorIdx >= staged.strPool.length) return false;
    const ownerId = ownerIds[ownerPoolIdx];
    const hash = parseDigestHex(hashHex);
    if (ownerId === undefined || !hash) return false;
    if (!setInItem(staged, `${rc}:${prefix}:${anchorIdx}`, slot, { order, hash, ownerId }))
      return false;
  }
  return withinStagedBudget(staged);
};

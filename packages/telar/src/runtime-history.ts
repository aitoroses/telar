import { readConversationChanges } from "./conversation.js";
import type { RuntimePlugin } from "./runtime.js";

const isRec = (v: unknown): v is Readonly<Record<string, unknown>> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const isSafeCount = (v: unknown): v is number =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const isSafeHandle = (v: unknown): v is number =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= -65_536;
const readOptHandle = (
  raw: Readonly<Record<string, unknown>>,
  k: string,
): number | null | undefined => {
  if (!Object.hasOwn(raw, k) || raw[k] === undefined) return undefined;
  return isSafeHandle(raw[k]) ? raw[k] : null;
};
const readOptTuples = <T>(
  raw: Readonly<Record<string, unknown>>,
  k: string,
  parse: (e: unknown) => T | undefined,
): readonly T[] | null | undefined => {
  if (!Object.hasOwn(raw, k) || raw[k] === undefined) return undefined;
  const v = raw[k];
  if (!Array.isArray(v)) return null;
  const out: T[] = [];
  for (const e of v) {
    const item = parse(e);
    if (item === undefined) return null;
    out.push(item);
  }
  return Object.freeze(out);
};
const readOptCountList = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptTuples(raw, k, (e) => (isSafeCount(e) ? e : undefined));
const readOptChangeRefs = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptTuples(raw, k, (e) =>
    Array.isArray(e) &&
    e.length === 10 &&
    isSafeCount(e[0]) &&
    isSafeCount(e[1]) &&
    typeof e[2] === "string" &&
    typeof e[3] === "string" &&
    isSafeHandle(e[4]) &&
    isSafeCount(e[5]) &&
    isSafeCount(e[6]) &&
    isSafeCount(e[7]) &&
    isSafeCount(e[8]) &&
    isSafeHandle(e[9])
      ? Object.freeze([e[0], e[1], e[2], e[3], e[4], e[5], e[6], e[7], e[8], e[9]] as const)
      : undefined,
  );
const readOptAliasHandles = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptTuples(raw, k, (e) =>
    Array.isArray(e) &&
    e.length === 4 &&
    isSafeCount(e[0]) &&
    typeof e[1] === "string" &&
    isSafeHandle(e[2]) &&
    e[2] < 0 &&
    isSafeCount(e[3])
      ? Object.freeze([e[0], e[1], e[2], e[3]] as const)
      : undefined,
  );
const readOptLocalExtLinks = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptTuples(raw, k, (e) =>
    Array.isArray(e) && e.length === 2 && isSafeCount(e[0]) && isSafeHandle(e[1]) && e[1] < 0
      ? Object.freeze([e[0], e[1]] as const)
      : undefined,
  );
const readOptAliasDeltaCompact = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptTuples(raw, k, (e) =>
    Array.isArray(e) &&
    e.length === 4 &&
    typeof e[0] === "string" &&
    isSafeHandle(e[1]) &&
    typeof e[2] === "string" &&
    isSafeHandle(e[3])
      ? Object.freeze([e[0], e[1], e[2], e[3]] as const)
      : undefined,
  );
const readStrList = (raw: unknown): readonly string[] | undefined => {
  if (!Array.isArray(raw)) return undefined;
  const out: string[] = [];
  for (let i = 0; i < raw.length; i += 1) {
    const v: unknown = raw[i];
    if (typeof v !== "string") return undefined;
    out.push(v);
  }
  return Object.freeze(out);
};
const readStrMap = (raw: unknown): Readonly<Record<string, string>> | undefined => {
  if (!isRec(raw)) return undefined;
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(raw)) {
    if (typeof v !== "string") return undefined;
    out[k] = v;
  }
  return Object.freeze(out);
};
const readItemMetaMap = (
  raw: unknown,
):
  | Readonly<
      Record<string, { readonly order: number; readonly hash: string; readonly owner: string }>
    >
  | undefined => {
  if (!isRec(raw)) return undefined;
  const out: Record<
    string,
    { readonly order: number; readonly hash: string; readonly owner: string }
  > = {};
  for (const [k, v] of Object.entries(raw)) {
    if (
      !isRec(v) ||
      !isSafeCount(v["order"]) ||
      typeof v["hash"] !== "string" ||
      typeof v["owner"] !== "string"
    )
      return undefined;
    out[k] = Object.freeze({ order: v["order"], hash: v["hash"], owner: v["owner"] });
  }
  return Object.freeze(out);
};
export type HistoryReducerReq = NonNullable<
  Parameters<NonNullable<RuntimePlugin["history"]>>[0]["reducer"]
>;
const readOptCounts = <K extends string>(
  raw: Readonly<Record<string, unknown>>,
  keys: readonly K[],
): Partial<Record<K, number>> | undefined => {
  const out: Partial<Record<K, number>> = {};
  for (const k of keys) {
    if (!Object.hasOwn(raw, k) || raw[k] === undefined) continue;
    const v = raw[k];
    if (!isSafeCount(v)) return undefined;
    out[k] = v;
  }
  return out;
};
const readOptVal = <T>(
  raw: Readonly<Record<string, unknown>>,
  k: string,
  ok: (v: unknown) => v is T,
): T | null | undefined =>
  !Object.hasOwn(raw, k) || raw[k] === undefined ? undefined : ok(raw[k]) ? raw[k] : null;
const isNonEmptyStr = (v: unknown): v is string => typeof v === "string" && v.length > 0;
const isBool = (v: unknown): v is boolean => typeof v === "boolean";
const readOptStageId = (raw: Readonly<Record<string, unknown>>) =>
  readOptVal(raw, "stageId", isNonEmptyStr);
const readOptCount = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptVal(raw, k, isSafeCount);
const readOptBool = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptVal(raw, k, isBool);
const readOptStrList = (raw: Readonly<Record<string, unknown>>, k: string) => {
  if (!Object.hasOwn(raw, k) || raw[k] === undefined) return undefined;
  return readStrList(raw[k]) ?? null;
};
const readOptCompactRefList = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptTuples(raw, k, (e) =>
    Array.isArray(e) &&
    e.length === 4 &&
    typeof e[0] === "string" &&
    typeof e[1] === "string" &&
    isSafeHandle(e[2]) &&
    isSafeCount(e[3])
      ? Object.freeze([e[0], e[1], e[2], e[3]] as const)
      : undefined,
  );
const readOptCompactMetaList = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptTuples(raw, k, (e) =>
    Array.isArray(e) &&
    e.length === 7 &&
    typeof e[0] === "string" &&
    typeof e[1] === "string" &&
    isSafeHandle(e[2]) &&
    isSafeCount(e[3]) &&
    isSafeCount(e[4]) &&
    typeof e[5] === "string" &&
    isSafeHandle(e[6])
      ? Object.freeze([e[0], e[1], e[2], e[3], e[4], e[5], e[6]] as const)
      : undefined,
  );

export const readReducerInput = (raw: unknown): HistoryReducerReq | undefined => {
  if (!isRec(raw) || !isSafeCount(raw["line"])) return undefined;
  const phase = raw["phase"];
  if (phase === "drop") {
    const stageIds = readStrList(raw["stageIds"]);
    if (!stageIds) return undefined;
    return Object.freeze({ phase: "drop", stageIds, line: raw["line"] });
  }
  if (phase === "stage") {
    const stageId = raw["stageId"];
    const reset = raw["reset"];
    const fin = raw["final"];
    const counts = readOptCounts(raw, ["baseOffset", "hashCap", "maxBytes"]);
    if (
      typeof stageId !== "string" ||
      stageId.length === 0 ||
      typeof reset !== "boolean" ||
      typeof fin !== "boolean" ||
      !counts
    )
      return undefined;
    return Object.freeze({
      phase: "stage",
      stageId,
      line: raw["line"],
      reset,
      final: fin,
      ...counts,
    });
  }
  if (phase === "keys") {
    const stageId = readOptStageId(raw);
    const counts = readOptCounts(raw, ["maxBytes"]);
    if (stageId === null || !counts) return undefined;
    return Object.freeze({
      phase: "keys",
      ...(stageId === undefined ? {} : { stageId }),
      line: raw["line"],
      ...counts,
    });
  }
  if (phase === "items") {
    const stageId = readOptStageId(raw);
    const seen = readStrList(raw["seen"]);
    const aliases = readStrMap(raw["aliases"]);
    const aliasHandles = readOptAliasHandles(raw, "aliasHandles");
    const localExtLinks = readOptLocalExtLinks(raw, "localExtLinks");
    const moreInputs = readOptBool(raw, "moreInputs");
    const counts = readOptCounts(raw, ["maxBytes", "maxChanges", "maxIncomingBytes"]);
    if (
      !seen ||
      !aliases ||
      !counts ||
      stageId === null ||
      aliasHandles === null ||
      localExtLinks === null ||
      moreInputs === null
    )
      return undefined;
    return Object.freeze({
      phase: "items",
      line: raw["line"],
      seen,
      aliases,
      ...(stageId === undefined ? {} : { stageId }),
      ...(aliasHandles === undefined ? {} : { aliasHandles }),
      ...(localExtLinks === undefined ? {} : { localExtLinks }),
      ...(moreInputs === undefined ? {} : { moreInputs }),
      ...counts,
    });
  }
  if (phase === "reduce") {
    const stageId = readOptStageId(raw);
    const nextOrder = raw["nextOrder"];
    const seen = readStrList(raw["seen"]);
    const aliases = readStrMap(raw["aliases"]);
    const aliasHandles = readOptAliasHandles(raw, "aliasHandles");
    const localExtLinks = readOptLocalExtLinks(raw, "localExtLinks");
    const items = readItemMetaMap(raw["items"]);
    const ownerPool = readOptStrList(raw, "ownerPool");
    const itemMeta = readOptCompactMetaList(raw, "itemMeta");
    const moreInputs = readOptBool(raw, "moreInputs");
    const inlineChanges = readOptBool(raw, "inlineChanges");
    const counts = readOptCounts(raw, [
      "hashCap",
      "maxBytes",
      "maxChanges",
      "maxChangeBytes",
      "maxIncomingBytes",
    ]);
    if (
      !isSafeCount(nextOrder) ||
      !seen ||
      !aliases ||
      !items ||
      !counts ||
      stageId === null ||
      moreInputs === null ||
      inlineChanges === null ||
      aliasHandles === null ||
      localExtLinks === null ||
      ownerPool === null ||
      itemMeta === null
    )
      return undefined;
    return Object.freeze({
      phase: "reduce",
      line: raw["line"],
      nextOrder,
      seen,
      aliases,
      items,
      ...(stageId === undefined ? {} : { stageId }),
      ...(aliasHandles === undefined ? {} : { aliasHandles }),
      ...(localExtLinks === undefined ? {} : { localExtLinks }),
      ...(ownerPool === undefined ? {} : { ownerPool }),
      ...(itemMeta === undefined ? {} : { itemMeta }),
      ...(moreInputs === undefined ? {} : { moreInputs }),
      ...(inlineChanges === undefined ? {} : { inlineChanges }),
      ...counts,
    });
  }
  if (phase === "pull") {
    const stageId = raw["stageId"];
    const maxBytes = raw["maxBytes"];
    if (typeof stageId !== "string" || stageId.length === 0 || !isSafeCount(maxBytes))
      return undefined;
    return Object.freeze({ phase: "pull", stageId, line: raw["line"], maxBytes });
  }
  return undefined;
};

const readKeysBody = (raw: unknown) => {
  if (!isRec(raw)) return undefined;
  const lines = raw["lines"];
  const hasVisible = raw["hasVisible"];
  const replayKeys = readStrList(raw["replayKeys"]);
  const aliasKeys = readStrList(raw["aliasKeys"]);
  const done = readOptBool(raw, "done");
  if (
    !isSafeCount(lines) ||
    typeof hasVisible !== "boolean" ||
    !replayKeys ||
    !aliasKeys ||
    done === null
  )
    return undefined;
  return Object.freeze({
    lines,
    hasVisible,
    replayKeys,
    aliasKeys,
    ...(done === undefined ? {} : { done }),
  });
};

const readPullChunks = (raw: unknown) => {
  if (!Array.isArray(raw)) return undefined;
  const out = [];
  for (const c of raw) {
    if (
      !isRec(c) ||
      !isSafeCount(c["index"]) ||
      typeof c["id"] !== "string" ||
      !isSafeCount(c["order"]) ||
      !isSafeCount(c["revision"]) ||
      (c["role"] !== "user" && c["role"] !== "assistant") ||
      typeof c["text"] !== "string" ||
      typeof c["complete"] !== "boolean"
    )
      return undefined;
    const anchorPrefix =
      Object.hasOwn(c, "anchorPrefix") && c["anchorPrefix"] !== undefined
        ? c["anchorPrefix"]
        : undefined;
    const anchorIdx = readOptHandle(c, "anchorIdx");
    const counts = readOptCounts(c, ["slot", "textBytes"]);
    if (
      (anchorPrefix !== undefined && typeof anchorPrefix !== "string") ||
      anchorIdx === null ||
      !counts
    )
      return undefined;
    out.push(
      Object.freeze({
        index: c["index"],
        id: c["id"],
        ...(anchorPrefix === undefined ? {} : { anchorPrefix }),
        ...(anchorIdx === undefined ? {} : { anchorIdx }),
        ...counts,
        order: c["order"],
        revision: c["revision"],
        role: c["role"],
        text: c["text"],
        complete: c["complete"],
      }),
    );
  }
  return Object.freeze(out);
};

export const readReducerOutput = (phase: HistoryReducerReq["phase"], out: unknown): unknown => {
  if (!isRec(out) || out["phase"] !== phase) return undefined;
  if (phase === "drop") {
    const dropped = out["dropped"];
    const confirmed =
      Object.hasOwn(out, "confirmed") && out["confirmed"] !== undefined
        ? readStrList(out["confirmed"])
        : undefined;
    if (
      !isSafeCount(dropped) ||
      (Object.hasOwn(out, "confirmed") && out["confirmed"] !== undefined && !confirmed)
    )
      return undefined;
    return Object.freeze({
      phase: "drop",
      dropped,
      ...(confirmed === undefined ? {} : { confirmed }),
    });
  }
  if (phase === "stage") {
    const hashedBytes = out["hashedBytes"];
    if (out["accepted"] !== true || !isSafeCount(hashedBytes)) return undefined;
    if (!Object.hasOwn(out, "keys") || out["keys"] === undefined)
      return Object.freeze({ phase: "stage", accepted: true, hashedBytes });
    const keys = readKeysBody(out["keys"]);
    if (!keys) return undefined;
    return Object.freeze({ phase: "stage", accepted: true, hashedBytes, keys });
  }
  if (phase === "keys") {
    const body = readKeysBody(out);
    return body ? Object.freeze({ phase: "keys", ...body }) : undefined;
  }
  if (phase === "items") {
    const itemKeys = readStrList(out["itemKeys"]);
    const itemPool = readOptStrList(out, "itemPool");
    const itemPoolPos = readOptCountList(out, "itemPoolPos");
    const itemRefs = readOptCompactRefList(out, "itemRefs");
    const admittedLines = readOptCount(out, "admittedLines");
    const done = readOptBool(out, "done");
    if (
      !itemKeys ||
      itemPool === null ||
      itemPoolPos === null ||
      itemRefs === null ||
      admittedLines === null ||
      done === null
    )
      return undefined;
    return Object.freeze({
      phase: "items",
      itemKeys,
      ...(itemPool === undefined ? {} : { itemPool }),
      ...(itemPoolPos === undefined ? {} : { itemPoolPos }),
      ...(itemRefs === undefined ? {} : { itemRefs }),
      ...(admittedLines === undefined ? {} : { admittedLines }),
      ...(done === undefined ? {} : { done }),
    });
  }
  if (phase === "pull") {
    const done = out["done"];
    const chunks = readPullChunks(out["chunks"]);
    if (typeof done !== "boolean" || !chunks) return undefined;
    return Object.freeze({ phase: "pull", done, chunks });
  }
  if (out["done"] === false) {
    const hashedBytes = out["hashedBytes"];
    const seenDelta = readOptStrList(out, "seenDelta");
    const hasAlias = Object.hasOwn(out, "aliasDelta") && out["aliasDelta"] !== undefined;
    const aliasDelta = hasAlias ? readStrMap(out["aliasDelta"]) : undefined;
    const aliasDeltaCompact = readOptAliasDeltaCompact(out, "aliasDeltaCompact");
    const hasItem = Object.hasOwn(out, "itemDelta") && out["itemDelta"] !== undefined;
    const itemDelta = hasItem ? readItemMetaMap(out["itemDelta"]) : undefined;
    const deltaPool = readOptStrList(out, "deltaPool");
    const deltaPoolPos = readOptCountList(out, "deltaPoolPos");
    const itemDeltaCompact = readOptCompactMetaList(out, "itemDeltaCompact");
    const changeRefs = readOptChangeRefs(out, "changeRefs");
    if (
      !isSafeCount(hashedBytes) ||
      seenDelta === null ||
      aliasDeltaCompact === null ||
      deltaPool === null ||
      deltaPoolPos === null ||
      itemDeltaCompact === null ||
      changeRefs === null ||
      (hasAlias && !aliasDelta) ||
      (hasItem && !itemDelta)
    )
      return undefined;
    return Object.freeze({
      phase: "reduce",
      done: false,
      hashedBytes,
      ...(seenDelta === undefined ? {} : { seenDelta }),
      ...(aliasDelta === undefined ? {} : { aliasDelta }),
      ...(aliasDeltaCompact === undefined ? {} : { aliasDeltaCompact }),
      ...(itemDelta === undefined ? {} : { itemDelta }),
      ...(deltaPool === undefined ? {} : { deltaPool }),
      ...(deltaPoolPos === undefined ? {} : { deltaPoolPos }),
      ...(itemDeltaCompact === undefined ? {} : { itemDeltaCompact }),
      ...(changeRefs === undefined ? {} : { changeRefs }),
    });
  }
  const line = out["line"];
  const nextOrder = out["nextOrder"];
  const seenDelta = readStrList(out["seenDelta"]);
  const aliasDelta = readStrMap(out["aliasDelta"]);
  const aliasDeltaCompact = readOptAliasDeltaCompact(out, "aliasDeltaCompact");
  const itemDelta = readItemMetaMap(out["itemDelta"]);
  const deltaPool = readOptStrList(out, "deltaPool");
  const deltaPoolPos = readOptCountList(out, "deltaPoolPos");
  const itemDeltaCompact = readOptCompactMetaList(out, "itemDeltaCompact");
  const changes = readConversationChanges(out["changes"]);
  const changeRefs = readOptChangeRefs(out, "changeRefs");
  const counts = readOptCounts(out, ["hashedBytes", "changeCount", "changeBytes", "incomingBytes"]);
  if (
    !isSafeCount(line) ||
    !isSafeCount(nextOrder) ||
    !seenDelta ||
    !aliasDelta ||
    !itemDelta ||
    !changes ||
    !counts ||
    aliasDeltaCompact === null ||
    deltaPool === null ||
    deltaPoolPos === null ||
    itemDeltaCompact === null ||
    changeRefs === null
  )
    return undefined;
  return Object.freeze({
    phase: "reduce",
    ...(out["done"] === true ? { done: true } : {}),
    line,
    nextOrder,
    seenDelta,
    aliasDelta,
    ...(aliasDeltaCompact === undefined ? {} : { aliasDeltaCompact }),
    itemDelta,
    ...(deltaPool === undefined ? {} : { deltaPool }),
    ...(deltaPoolPos === undefined ? {} : { deltaPoolPos }),
    ...(itemDeltaCompact === undefined ? {} : { itemDeltaCompact }),
    changes,
    ...(changeRefs === undefined ? {} : { changeRefs }),
    ...counts,
  });
};

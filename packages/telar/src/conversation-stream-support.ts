export const MAX_FRAME_BYTES: number = 1_048_576;
export const MAX_DEPTH: number = 64;
export const MAX_SHORT_CHARS: number = 32;
export const MAX_EPOCH_ESCAPED_BYTES: number = 2_048;
export const FMT_PREFIX: string = "telar.conversation/";
export const NON_ASCII: RegExp = /[\u0080-\uffff]/;

export const OBJ_KEY_OR_END: number = 0;
export const OBJ_COLON: number = 1;
export const OBJ_VAL: number = 2;
export const OBJ_COMMA_OR_END: number = 3;
export const OBJ_KEY: number = 4;
export const ARR_VAL_OR_END: number = 5;
export const ARR_COMMA_OR_END: number = 6;
export const ARR_VAL: number = 7;

export const TOK_VALUE: number = 0;
export const TOK_STR: number = 1;
export const TOK_NUM: number = 2;
export const TOK_LIT: number = 3;

export const STR_NORMAL: number = 0;
export const STR_ESC: number = 1;
export const STR_U1: number = 2;
export const STR_U4: number = 5;

export const NUM_SIGN: number = 0;
export const NUM_ZERO: number = 1;
export const NUM_INT: number = 2;
export const NUM_DOT: number = 3;
export const NUM_FRAC: number = 4;
export const NUM_EXP_SIGN: number = 5;
export const NUM_EXP_FIRST: number = 6;
export const NUM_EXP: number = 7;

export const SROLE_COLLECT: number = 0;
export const SROLE_REQ_ID: number = 1;
export const SROLE_FORMAT: number = 2;
export const SROLE_BINDING: number = 3;
export const SROLE_SHORT: number = 4;
export const SROLE_ID_CHECK: number = 5;
export const SROLE_TEXT_CHECK: number = 6;
export const SROLE_EPOCH: number = 7;
export const SROLE_SKIP: number = 8;

export const ITEM_KEY_ID: number = 1;
export const ITEM_KEY_ORDER: number = 2;
export const ITEM_KEY_REVISION: number = 4;
export const ITEM_KEY_ROLE: number = 8;
export const ITEM_KEY_TEXT: number = 16;
export const ITEM_ALL_KEYS: number = 31;

export type ContainerRole =
  | "mat"
  | "root"
  | "cursor"
  | "items"
  | "item"
  | "streamItem"
  | "questions"
  | "question"
  | "skip";

export interface ListState {
  itemCount: number;
  prevOrder: number;
  readonly itemIds: Set<string>;
  readonly itemPrefixed: Set<string>;
  itemPrefix: string;
  prevItemId: string;
}

export interface CellState {
  seenMask: number;
  sId: string;
  sOrder: number;
  sRev: number;
  sRoleOk: boolean;
  sTextOk: boolean;
}

export interface ContainerFrame {
  readonly kind: "obj" | "arr";
  readonly role: ContainerRole;
  expect: number;
  keys: Set<string> | undefined;
  curKey: string;
  readonly obj: Record<string, unknown> | undefined;
  readonly arr: unknown[] | undefined;
  valid: boolean;
  readonly list: ListState | undefined;
  readonly cell: CellState | undefined;
}

export interface StreamBindingTarget {
  readonly instance: string;
  readonly surface: string;
  readonly seat: string;
  readonly generation: string;
}

export interface StreamCursorMeta {
  readonly epoch: string;
  readonly offset: number;
  readonly matched: boolean;
  readonly oversized: boolean;
}

export interface StreamFeedResult {
  readonly ok: boolean;
  readonly done: boolean;
  readonly reqChunk: string;
  readonly root: Record<string, unknown> | undefined;
  readonly cursorMeta: StreamCursorMeta | undefined;
}

export interface StreamingJsonParser {
  feed(chunk: string, isFinal: boolean): StreamFeedResult;
  bytes(): number;
}

export interface StreamParserOptions {
  readonly materialize: boolean;
  readonly emitRequestId: boolean;
  readonly wantBinding: StreamBindingTarget | undefined;
  readonly expectedEpoch: string | undefined;
}

export const isObjRec = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

export const defineOwn = (obj: Record<string, unknown>, key: string, value: unknown): void => {
  Object.defineProperty(obj, key, {
    value,
    enumerable: true,
    writable: true,
    configurable: true,
  });
};

export const utf8ByteLen = (s: string): number => {
  if (s.length === 0) return 0;
  if (!NON_ASCII.test(s)) return s.length;
  let bytes = s.length;
  for (let i = 0; i < s.length; i += 1) {
    const c = s.charCodeAt(i);
    if (c < 0x80) continue;
    bytes += c < 0x800 || (c >= 0xd800 && c <= 0xdfff) ? 1 : 2;
  }
  return bytes;
};

export const jsonEscapedUnitBytes = (c: number): number => {
  if (
    c === 0x22 ||
    c === 0x5c ||
    c === 0x08 ||
    c === 0x0c ||
    c === 0x0a ||
    c === 0x0d ||
    c === 0x09
  ) {
    return 2;
  }
  if (c < 0x20) return 6;
  if (c < 0x80) return 1;
  if (c < 0x800 || (c >= 0xd800 && c <= 0xdfff)) return 2;
  return 3;
};

export const hexVal = (c: number): number => {
  if (c >= 48 && c <= 57) return c - 48;
  if (c >= 97 && c <= 102) return c - 87;
  if (c >= 65 && c <= 70) return c - 55;
  return -1;
};

export const isSafeCount = (v: unknown): v is number =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= 0;

export const detachStr = (s: string): string => (s.length <= 16 ? s : s.slice(0, 1) + s.slice(1));

const commonPrefixLen = (a: string, b: string): number => {
  const lim = a.length < b.length ? a.length : b.length;
  let k = 0;
  while (k < lim && a.charCodeAt(k) === b.charCodeAt(k)) k += 1;
  return k;
};

const shrinkItemPrefix = (parent: ListState, nextLen: number): void => {
  const prefixed = parent.itemPrefixed;
  const tail = parent.itemPrefix.slice(nextLen);
  const nextPrefix = detachStr(parent.itemPrefix.slice(0, nextLen));
  const updated: string[] = [];
  for (const suffix of prefixed) {
    updated.push(tail + suffix);
  }
  prefixed.clear();
  for (const s of updated) {
    prefixed.add(s);
  }
  parent.itemPrefix = nextPrefix;
};

export const addUniqueItemId = (parent: ListState, id: string): boolean => {
  const other = parent.itemIds;
  const prefixed = parent.itemPrefixed;
  if (parent.itemPrefix.length === 0 && parent.prevItemId.length >= 32) {
    const lcp = commonPrefixLen(parent.prevItemId, id);
    if (lcp >= 32) {
      const pfx = detachStr(id.slice(0, lcp));
      parent.itemPrefix = pfx;
      parent.prevItemId = "";
      for (const existing of other) {
        if (existing.startsWith(pfx)) {
          other.delete(existing);
          prefixed.add(detachStr(existing.slice(lcp)));
        }
      }
    }
  } else if (parent.itemPrefix.length > 0 && !id.startsWith(parent.itemPrefix)) {
    const lcp = commonPrefixLen(parent.itemPrefix, id);
    if (lcp >= 32) {
      shrinkItemPrefix(parent, lcp);
      for (const existing of other) {
        if (existing.startsWith(parent.itemPrefix)) {
          other.delete(existing);
          prefixed.add(detachStr(existing.slice(lcp)));
        }
      }
    }
  }
  if (parent.itemPrefix.length === 0) {
    parent.prevItemId = detachStr(id);
  }
  if (parent.itemPrefix.length > 0 && id.startsWith(parent.itemPrefix)) {
    const suffix = detachStr(id.slice(parent.itemPrefix.length));
    if (prefixed.has(suffix)) return false;
    prefixed.add(suffix);
    return true;
  }
  if (other.has(id)) return false;
  other.add(detachStr(id));
  return true;
};

export const itemKeyBit = (key: string): number => {
  switch (key) {
    case "id":
      return ITEM_KEY_ID;
    case "order":
      return ITEM_KEY_ORDER;
    case "revision":
      return ITEM_KEY_REVISION;
    case "role":
      return ITEM_KEY_ROLE;
    case "text":
      return ITEM_KEY_TEXT;
    default:
      return 0;
  }
};

export const isValidStreamQuestion = (obj: Record<string, unknown>): boolean => {
  const keys = Object.keys(obj);
  if (keys.length !== 2) return false;
  return obj["id"] === "x" && obj["question"] === "";
};

export const bindingField = (
  target: StreamBindingTarget | undefined,
  key: string,
): string | undefined => {
  if (!target) return undefined;
  switch (key) {
    case "instance":
      return target.instance;
    case "surface":
      return target.surface;
    case "seat":
      return target.seat;
    case "generation":
      return target.generation;
    default:
      return undefined;
  }
};

export const attachStreamItemField = (top: ContainerFrame, val: unknown): void => {
  const cell = top.cell;
  if (cell === undefined) return;
  switch (top.curKey) {
    case "id":
      if (typeof val === "string" && val.isWellFormed() && val.trim().length > 0) {
        cell.sId = val;
      } else {
        top.valid = false;
      }
      break;
    case "order":
      if (isSafeCount(val)) cell.sOrder = val;
      else top.valid = false;
      break;
    case "revision":
      if (isSafeCount(val)) cell.sRev = val;
      else top.valid = false;
      break;
    case "role":
      if (val === "user" || val === "assistant") cell.sRoleOk = true;
      else top.valid = false;
      break;
    case "text":
      if (val === "") cell.sTextOk = true;
      else top.valid = false;
      break;
    default:
      top.valid = false;
      break;
  }
};

export const admitStreamItem = (top: ContainerFrame, list: ListState): boolean => {
  const cell = top.cell;
  if (cell === undefined) return false;
  const ok =
    top.valid &&
    cell.seenMask === ITEM_ALL_KEYS &&
    cell.sId.length > 0 &&
    cell.sOrder >= 0 &&
    cell.sRev >= 0 &&
    cell.sRoleOk &&
    cell.sTextOk &&
    (list.itemCount === 0 || list.prevOrder < cell.sOrder) &&
    addUniqueItemId(list, cell.sId);
  cell.sId = "";
  if (ok) {
    list.prevOrder = cell.sOrder;
    list.itemCount += 1;
  }
  return ok;
};

export const clearList = (list: ListState): void => {
  list.itemIds.clear();
  list.itemPrefixed.clear();
  list.itemPrefix = "";
  list.prevItemId = "";
};

export class StrBuf {
  private single = "";
  private hasSingle = false;
  private readonly parts: string[] = [];

  push(piece: string): void {
    if (!this.hasSingle && this.parts.length === 0) {
      this.single = piece;
      this.hasSingle = true;
      return;
    }
    if (this.hasSingle) {
      this.parts.push(this.single);
      this.single = "";
      this.hasSingle = false;
    }
    this.parts.push(piece);
  }

  take(): string {
    if (this.hasSingle) {
      const s = this.single;
      this.single = "";
      this.hasSingle = false;
      return s;
    }
    if (this.parts.length === 0) return "";
    const out = this.parts.join("");
    this.parts.length = 0;
    return out;
  }

  reset(): void {
    this.single = "";
    this.hasSingle = false;
    this.parts.length = 0;
  }

  detach(): void {
    if (this.hasSingle) this.single = detachStr(this.single);
    for (let k = 0; k < this.parts.length; k += 1) {
      const p = this.parts[k];
      if (p !== undefined && p.length > 16) this.parts[k] = detachStr(p);
    }
  }
}

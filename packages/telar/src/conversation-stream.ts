const MAX_FRAME_BYTES = 1_048_576;
const MAX_DEPTH = 64;
const MAX_SHORT_CHARS = 32;
const MAX_EPOCH_ESCAPED_BYTES = 2_048;
const FMT_PREFIX = "telar.conversation/";
const NON_ASCII = /[\u0080-\uffff]/;

const OBJ_KEY_OR_END = 0;
const OBJ_COLON = 1;
const OBJ_VAL = 2;
const OBJ_COMMA_OR_END = 3;
const OBJ_KEY = 4;
const ARR_VAL_OR_END = 5;
const ARR_COMMA_OR_END = 6;
const ARR_VAL = 7;

const TOK_VALUE = 0;
const TOK_STR = 1;
const TOK_NUM = 2;
const TOK_LIT = 3;

const STR_NORMAL = 0;
const STR_ESC = 1;
const STR_U1 = 2;
const STR_U4 = 5;

const NUM_SIGN = 0;
const NUM_ZERO = 1;
const NUM_INT = 2;
const NUM_DOT = 3;
const NUM_FRAC = 4;
const NUM_EXP_SIGN = 5;
const NUM_EXP_FIRST = 6;
const NUM_EXP = 7;

const SROLE_COLLECT = 0;
const SROLE_REQ_ID = 1;
const SROLE_FORMAT = 2;
const SROLE_BINDING = 3;
const SROLE_SHORT = 4;
const SROLE_ID_CHECK = 5;
const SROLE_TEXT_CHECK = 6;
const SROLE_EPOCH = 7;
const SROLE_SKIP = 8;

const ITEM_KEY_ID = 1;
const ITEM_KEY_ORDER = 2;
const ITEM_KEY_REVISION = 4;
const ITEM_KEY_ROLE = 8;
const ITEM_KEY_TEXT = 16;
const ITEM_ALL_KEYS = 31;

type ContainerRole =
  | "mat"
  | "root"
  | "cursor"
  | "items"
  | "item"
  | "streamItem"
  | "questions"
  | "question"
  | "skip";

interface ContainerFrame {
  readonly kind: "obj" | "arr";
  readonly role: ContainerRole;
  expect: number;
  keys: Set<string> | undefined;
  curKey: string;
  readonly obj: Record<string, unknown> | undefined;
  readonly arr: unknown[] | undefined;
  valid: boolean;
  itemCount: number;
  prevOrder: number;
  readonly itemIds: Set<string> | undefined;
  readonly itemPrefixed: Set<string> | undefined;
  itemPrefix: string;
  prevItemId: string;
  seenMask: number;
  sId: string;
  sOrder: number;
  sRev: number;
  sRoleOk: boolean;
  sTextOk: boolean;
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

const isObjRec = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

const defineOwn = (obj: Record<string, unknown>, key: string, value: unknown): void => {
  Object.defineProperty(obj, key, {
    value,
    enumerable: true,
    writable: true,
    configurable: true,
  });
};

const utf8ByteLen = (s: string): number => {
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

const jsonEscapedUnitBytes = (c: number): number => {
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

const hexVal = (c: number): number => {
  if (c >= 48 && c <= 57) return c - 48;
  if (c >= 97 && c <= 102) return c - 87;
  if (c >= 65 && c <= 70) return c - 55;
  return -1;
};

const isSafeCount = (v: unknown): v is number =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= 0;

const detachStr = (s: string): string => (s.length <= 16 ? s : s.slice(0, 1) + s.slice(1));

const commonPrefixLen = (a: string, b: string): number => {
  const lim = a.length < b.length ? a.length : b.length;
  let k = 0;
  while (k < lim && a.charCodeAt(k) === b.charCodeAt(k)) k += 1;
  return k;
};

const shrinkItemPrefix = (parent: ContainerFrame, nextLen: number): void => {
  const prefixed = parent.itemPrefixed;
  if (!prefixed) return;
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

const addUniqueItemId = (parent: ContainerFrame, id: string): boolean => {
  const other = parent.itemIds;
  const prefixed = parent.itemPrefixed;
  if (!other || !prefixed) return false;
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

const itemKeyBit = (key: string): number => {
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

const isValidStreamQuestion = (obj: Record<string, unknown>): boolean => {
  const keys = Object.keys(obj);
  if (keys.length !== 2) return false;
  return obj["id"] === "x" && obj["question"] === "";
};

const bindingField = (target: StreamBindingTarget | undefined, key: string): string | undefined => {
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

export function createStreamingJsonParser(opts: StreamParserOptions): StreamingJsonParser {
  const materialize = opts.materialize;
  const emitRequestId = opts.emitRequestId;
  const wantBinding = opts.wantBinding;
  const expectedEpoch = opts.expectedEpoch;

  const stack: ContainerFrame[] = [];
  let totalBytes = 0;
  let failed = false;
  let lexicalError = false;
  let rootDone = false;
  let rootVal: Record<string, unknown> | undefined;
  let tokMode = TOK_VALUE;

  let litTarget = "";
  let litPos = 0;
  let litVal: unknown = null;

  let numState = NUM_INT;
  let numVal = 0;
  let numPlain = true;

  let strIsKey = false;
  let strRole = SROLE_COLLECT;
  let strState = STR_NORMAL;
  let strUVal = 0;
  let strPendingHi = 0;
  let strWellFormed = true;
  let strNonBlank = false;
  let strSingle = "";
  let strHasSingle = false;
  const strParts: string[] = [];
  let strLen = 0;
  let strOverflow = false;
  let strEscBytes = 0;
  let strMatchTarget = "";
  let strMatchPos = 0;
  let strMatched = true;
  let fmtPrefixOk = true;
  let fmtDigits = 0;
  let fmtAllDigits = true;
  let fmtExactV1 = true;

  const turnReqParts: string[] = [];
  let cursorEpoch = "";
  let cursorEpochMatched = false;
  let cursorEpochOversized = false;
  let cursorOffset = -1;
  let hasCursorObj = false;

  const pushStrPart = (piece: string): void => {
    if (!strHasSingle && strParts.length === 0) {
      strSingle = piece;
      strHasSingle = true;
      return;
    }
    if (strHasSingle) {
      strParts.push(strSingle);
      strSingle = "";
      strHasSingle = false;
    }
    strParts.push(piece);
  };

  const takeStrBuf = (): string => {
    if (strHasSingle) {
      const s = strSingle;
      strSingle = "";
      strHasSingle = false;
      return s;
    }
    if (strParts.length === 0) return "";
    const out = strParts.join("");
    strParts.length = 0;
    return out;
  };

  const resetStrBuf = (): void => {
    strSingle = "";
    strHasSingle = false;
    strParts.length = 0;
  };

  const pushContainer = (kind: "obj" | "arr", role: ContainerRole): boolean => {
    if (stack.length >= MAX_DEPTH) {
      failed = true;
      return false;
    }
    const needsObj = kind === "obj" && role !== "skip" && role !== "streamItem";
    const needsKeys = kind === "obj" && role !== "streamItem";
    const needsArr = kind === "arr" && role === "mat";
    stack.push({
      kind,
      role,
      expect: kind === "obj" ? OBJ_KEY_OR_END : ARR_VAL_OR_END,
      keys: needsKeys ? new Set() : undefined,
      curKey: "",
      obj: needsObj ? {} : undefined,
      arr: needsArr ? [] : undefined,
      valid: true,
      itemCount: 0,
      prevOrder: -1,
      itemIds: role === "items" ? new Set() : undefined,
      itemPrefixed: role === "items" ? new Set() : undefined,
      itemPrefix: "",
      prevItemId: "",
      seenMask: 0,
      sId: "",
      sOrder: -1,
      sRev: -1,
      sRoleOk: false,
      sTextOk: false,
    });
    return true;
  };

  const attachStreamItemField = (top: ContainerFrame, val: unknown): void => {
    switch (top.curKey) {
      case "id":
        if (typeof val === "string" && val.isWellFormed() && val.trim().length > 0) {
          top.sId = val;
        } else {
          top.valid = false;
        }
        break;
      case "order":
        if (isSafeCount(val)) top.sOrder = val;
        else top.valid = false;
        break;
      case "revision":
        if (isSafeCount(val)) top.sRev = val;
        else top.valid = false;
        break;
      case "role":
        if (val === "user" || val === "assistant") top.sRoleOk = true;
        else top.valid = false;
        break;
      case "text":
        if (val === "") top.sTextOk = true;
        else top.valid = false;
        break;
      default:
        top.valid = false;
        break;
    }
  };

  const attachValue = (val: unknown): void => {
    const top = stack[stack.length - 1];
    if (!top) {
      failed = true;
      return;
    }
    if (top.kind === "obj") {
      if (top.role === "streamItem") {
        attachStreamItemField(top, val);
      } else if (top.obj !== undefined) {
        defineOwn(top.obj, top.curKey, val);
      }
      top.expect = OBJ_COMMA_OR_END;
      return;
    }
    if (top.arr !== undefined) {
      top.arr.push(val);
    } else if (top.role === "items") {
      top.valid = false;
    } else if (top.role === "questions") {
      if (isObjRec(val)) {
        if (!isValidStreamQuestion(val)) top.valid = false;
      } else {
        top.valid = false;
      }
    }
    top.expect = ARR_COMMA_OR_END;
  };

  const finishStreamItem = (top: ContainerFrame): void => {
    const parent = stack[stack.length - 1];
    if (!parent || parent.role !== "items") {
      failed = true;
      return;
    }
    const ok =
      top.valid &&
      top.seenMask === ITEM_ALL_KEYS &&
      top.sId.length > 0 &&
      top.sOrder >= 0 &&
      top.sRev >= 0 &&
      top.sRoleOk &&
      top.sTextOk &&
      (parent.itemCount === 0 || parent.prevOrder < top.sOrder) &&
      addUniqueItemId(parent, top.sId);
    top.sId = "";
    if (ok) {
      parent.prevOrder = top.sOrder;
      parent.itemCount += 1;
    } else {
      parent.valid = false;
    }
    parent.expect = ARR_COMMA_OR_END;
  };

  const closeContainer = (wantKind: "obj" | "arr"): void => {
    const top = stack.pop();
    if (!top || top.kind !== wantKind) {
      failed = true;
      return;
    }
    if (stack.length === 0) {
      rootDone = true;
      rootVal = top.obj;
      return;
    }
    if (top.role === "streamItem") {
      finishStreamItem(top);
      return;
    }
    if (top.role === "mat" || top.role === "item" || top.role === "question") {
      attachValue(top.kind === "obj" ? top.obj : top.arr);
    } else if (top.role === "cursor" && top.obj !== undefined) {
      const off = top.obj["offset"];
      if (isSafeCount(off)) {
        cursorOffset = off;
        hasCursorObj = true;
      }
      attachValue(top.obj);
    } else if (top.role === "items" || top.role === "questions") {
      top.itemIds?.clear();
      top.itemPrefixed?.clear();
      top.itemPrefix = "";
      top.prevItemId = "";
      attachValue(top.valid ? [] : null);
    } else {
      attachValue(top.kind === "obj" ? {} : []);
    }
  };

  const emitPiece = (piece: string): void => {
    if (piece.length === 0) return;
    switch (strRole) {
      case SROLE_COLLECT:
        pushStrPart(piece);
        break;
      case SROLE_REQ_ID:
        if (!strNonBlank && piece.trim().length > 0) strNonBlank = true;
        if (emitRequestId && strWellFormed) turnReqParts.push(piece);
        break;
      case SROLE_FORMAT:
        for (let i = 0; i < piece.length; i += 1) {
          const c = piece.charCodeAt(i);
          if (strLen < FMT_PREFIX.length) {
            if (c !== FMT_PREFIX.charCodeAt(strLen)) {
              fmtPrefixOk = false;
              fmtExactV1 = false;
            }
          } else {
            if (strLen === FMT_PREFIX.length) {
              if (c !== 49) fmtExactV1 = false;
            } else {
              fmtExactV1 = false;
            }
            if (c >= 48 && c <= 57) fmtDigits += 1;
            else fmtAllDigits = false;
          }
          strLen += 1;
        }
        break;
      case SROLE_BINDING:
        if (strMatched) {
          if (strMatchPos + piece.length > strMatchTarget.length) {
            strMatched = false;
          } else {
            for (let i = 0; i < piece.length; i += 1) {
              if (piece.charCodeAt(i) !== strMatchTarget.charCodeAt(strMatchPos + i)) {
                strMatched = false;
                break;
              }
            }
            strMatchPos += piece.length;
          }
        }
        break;
      case SROLE_SHORT:
        if (!strOverflow) {
          if (strLen + piece.length > MAX_SHORT_CHARS) {
            strOverflow = true;
            resetStrBuf();
          } else {
            pushStrPart(piece);
            strLen += piece.length;
          }
        }
        break;
      case SROLE_ID_CHECK:
        if (!strNonBlank && piece.trim().length > 0) strNonBlank = true;
        break;
      case SROLE_TEXT_CHECK:
      case SROLE_SKIP:
        break;
      case SROLE_EPOCH:
        if (!strNonBlank && piece.trim().length > 0) strNonBlank = true;
        if (strMatched && strMatchTarget.length > 0) {
          if (strMatchPos + piece.length > strMatchTarget.length) {
            strMatched = false;
          } else {
            for (let i = 0; i < piece.length; i += 1) {
              if (piece.charCodeAt(i) !== strMatchTarget.charCodeAt(strMatchPos + i)) {
                strMatched = false;
                break;
              }
            }
            strMatchPos += piece.length;
          }
        }
        if (!strOverflow) {
          let addedEsc = 0;
          for (let i = 0; i < piece.length; i += 1) {
            addedEsc += jsonEscapedUnitBytes(piece.charCodeAt(i));
          }
          if (strEscBytes + addedEsc > MAX_EPOCH_ESCAPED_BYTES) {
            strOverflow = true;
            resetStrBuf();
          } else {
            strEscBytes += addedEsc;
            pushStrPart(piece);
          }
        }
        break;
      default:
        break;
    }
  };

  const flushLoneHi = (): void => {
    if (strPendingHi === 0) return;
    const hi = strPendingHi;
    strPendingHi = 0;
    strWellFormed = false;
    if (strRole === SROLE_COLLECT) {
      pushStrPart(String.fromCharCode(hi));
    }
  };

  const startString = (isKey: boolean): void => {
    tokMode = TOK_STR;
    strIsKey = isKey;
    strState = STR_NORMAL;
    strUVal = 0;
    strPendingHi = 0;
    strWellFormed = true;
    strNonBlank = false;
    resetStrBuf();
    strLen = 0;
    strOverflow = false;
    strEscBytes = 0;
    strMatchTarget = "";
    strMatchPos = 0;
    strMatched = true;
    fmtPrefixOk = true;
    fmtDigits = 0;
    fmtAllDigits = true;
    fmtExactV1 = true;

    if (isKey || materialize) {
      strRole = SROLE_COLLECT;
      return;
    }
    const top = stack[stack.length - 1];
    if (!top || top.kind !== "obj") {
      strRole = SROLE_SKIP;
      return;
    }
    const key = top.curKey;
    if (top.role === "root") {
      if (key === "requestId") strRole = SROLE_REQ_ID;
      else if (key === "format") strRole = SROLE_FORMAT;
      else if (key === "instance" || key === "surface" || key === "seat" || key === "generation") {
        const target = bindingField(wantBinding, key);
        strRole = SROLE_BINDING;
        strMatchTarget = target ?? "";
        strMatched = target !== undefined;
      } else if (key === "kind" || key === "code" || key === "state") {
        strRole = SROLE_SHORT;
      } else if (key === "text" || key === "askId" || key === "attemptId" || key === "workId") {
        strRole = SROLE_ID_CHECK;
      } else {
        strRole = SROLE_SKIP;
      }
      return;
    }
    if (top.role === "cursor") {
      if (key === "epoch") {
        strRole = SROLE_EPOCH;
        strMatchTarget = expectedEpoch ?? "";
        strMatched = strMatchTarget.length > 0;
      } else {
        strRole = SROLE_SKIP;
      }
      return;
    }
    if (top.role === "item" || top.role === "streamItem") {
      if (key === "id") strRole = SROLE_COLLECT;
      else if (key === "role") strRole = SROLE_SHORT;
      else if (key === "text") strRole = SROLE_TEXT_CHECK;
      else strRole = SROLE_SKIP;
      return;
    }
    if (top.role === "question") {
      if (key === "id") strRole = SROLE_ID_CHECK;
      else if (key === "question") strRole = SROLE_TEXT_CHECK;
      else strRole = SROLE_SKIP;
      return;
    }
    strRole = SROLE_SKIP;
  };

  const finishString = (): void => {
    flushLoneHi();
    tokMode = TOK_VALUE;
    if (strIsKey) {
      const key = takeStrBuf();
      const top = stack[stack.length - 1];
      if (!top || top.kind !== "obj") {
        failed = true;
        return;
      }
      if (top.role === "streamItem") {
        const bit = itemKeyBit(key);
        if (bit !== 0) {
          if ((top.seenMask & bit) !== 0) lexicalError = true;
          else top.seenMask |= bit;
        } else {
          top.valid = false;
          if (top.keys === undefined) top.keys = new Set();
          if (top.keys.has(key)) lexicalError = true;
          else top.keys.add(detachStr(key));
        }
      } else if (top.keys !== undefined) {
        if (top.keys.has(key)) lexicalError = true;
        else top.keys.add(detachStr(key));
      }
      top.curKey = detachStr(key);
      top.expect = OBJ_COLON;
      return;
    }
    let val: unknown;
    switch (strRole) {
      case SROLE_COLLECT:
        val = takeStrBuf();
        break;
      case SROLE_REQ_ID:
      case SROLE_ID_CHECK:
        val = strWellFormed && strNonBlank ? "x" : "";
        break;
      case SROLE_FORMAT:
        if (strWellFormed && fmtPrefixOk && fmtExactV1 && strLen === FMT_PREFIX.length + 1) {
          val = "telar.conversation/1";
        } else if (strWellFormed && fmtPrefixOk && fmtDigits > 0 && fmtAllDigits) {
          val = "telar.conversation/0";
        } else {
          val = "";
        }
        break;
      case SROLE_BINDING:
        val =
          strWellFormed && strMatched && strMatchPos === strMatchTarget.length
            ? strMatchTarget
            : null;
        break;
      case SROLE_SHORT:
        val = strOverflow || !strWellFormed ? "" : takeStrBuf();
        break;
      case SROLE_TEXT_CHECK:
        val = strWellFormed ? "" : "\uD800";
        break;
      case SROLE_EPOCH:
        cursorEpochOversized = strOverflow;
        cursorEpochMatched =
          strWellFormed &&
          strMatchTarget.length > 0 &&
          strMatched &&
          strMatchPos === strMatchTarget.length;
        cursorEpoch = strOverflow ? "" : detachStr(takeStrBuf());
        val = strWellFormed && strNonBlank ? "x" : "";
        break;
      default:
        val = 1;
        break;
    }
    resetStrBuf();
    attachValue(val);
  };

  const handleUnicodeCodeUnit = (u: number): void => {
    if (strPendingHi !== 0) {
      if (u >= 0xdc00 && u <= 0xdfff) {
        const pair = String.fromCharCode(strPendingHi, u);
        strPendingHi = 0;
        emitPiece(pair);
        return;
      }
      flushLoneHi();
      if (u >= 0xd800 && u <= 0xdbff) {
        strPendingHi = u;
        return;
      }
      emitPiece(String.fromCharCode(u));
      return;
    }
    if (u >= 0xd800 && u <= 0xdbff) {
      strPendingHi = u;
      return;
    }
    if (u >= 0xdc00 && u <= 0xdfff) {
      strWellFormed = false;
      if (strRole === SROLE_COLLECT) pushStrPart(String.fromCharCode(u));
      return;
    }
    emitPiece(String.fromCharCode(u));
  };

  const stepString = (chunk: string, i: number): number => {
    const len = chunk.length;
    if (strState === STR_NORMAL) {
      const c = chunk.charCodeAt(i);
      if (c === 34) {
        finishString();
        return i + 1;
      }
      if (c === 92) {
        strState = STR_ESC;
        return i + 1;
      }
      if (c < 32) {
        failed = true;
        return len;
      }
      flushLoneHi();
      let j = i + 1;
      while (j < len) {
        const next = chunk.charCodeAt(j);
        if (next === 34 || next === 92 || next < 32) break;
        j += 1;
      }
      if (strRole === SROLE_SKIP) {
        return j;
      }
      if (strRole === SROLE_TEXT_CHECK) {
        for (let k = i; k < j; k += 1) {
          const code = chunk.charCodeAt(k);
          if (code >= 0xd800 && code <= 0xdfff) {
            if (code <= 0xdbff && k + 1 < j) {
              const lo = chunk.charCodeAt(k + 1);
              if (lo >= 0xdc00 && lo <= 0xdfff) {
                k += 1;
                continue;
              }
            }
            strWellFormed = false;
            break;
          }
        }
        return j;
      }
      if (strRole === SROLE_ID_CHECK || (strRole === SROLE_REQ_ID && !emitRequestId)) {
        for (let k = i; k < j; k += 1) {
          const code = chunk.charCodeAt(k);
          if (code >= 0xd800 && code <= 0xdfff) {
            if (code <= 0xdbff && k + 1 < j) {
              const lo = chunk.charCodeAt(k + 1);
              if (lo >= 0xdc00 && lo <= 0xdfff) {
                k += 1;
                strNonBlank = true;
                continue;
              }
            }
            strWellFormed = false;
            continue;
          }
          if (!strNonBlank) {
            if (code >= 33 && code <= 126) {
              strNonBlank = true;
            } else if (code >= 128 && String.fromCharCode(code).trim().length > 0) {
              strNonBlank = true;
            }
          }
        }
        return j;
      }
      if (strRole === SROLE_FORMAT) {
        for (let k = i; k < j; k += 1) {
          const code = chunk.charCodeAt(k);
          if (code >= 0xd800 && code <= 0xdfff) {
            if (code <= 0xdbff && k + 1 < j) {
              const lo = chunk.charCodeAt(k + 1);
              if (lo >= 0xdc00 && lo <= 0xdfff) {
                k += 1;
              } else {
                strWellFormed = false;
              }
            } else {
              strWellFormed = false;
            }
          }
          if (strLen < FMT_PREFIX.length) {
            if (code !== FMT_PREFIX.charCodeAt(strLen)) {
              fmtPrefixOk = false;
              fmtExactV1 = false;
            }
          } else {
            if (strLen === FMT_PREFIX.length) {
              if (code !== 49) fmtExactV1 = false;
            } else {
              fmtExactV1 = false;
            }
            if (code >= 48 && code <= 57) fmtDigits += 1;
            else fmtAllDigits = false;
          }
          strLen += 1;
        }
        return j;
      }
      if (strRole === SROLE_BINDING) {
        const span = j - i;
        if (strMatched) {
          if (strMatchPos + span > strMatchTarget.length) {
            strMatched = false;
          } else {
            for (let k = 0; k < span; k += 1) {
              if (chunk.charCodeAt(i + k) !== strMatchTarget.charCodeAt(strMatchPos + k)) {
                strMatched = false;
                break;
              }
            }
            strMatchPos += span;
          }
        }
        return j;
      }
      if (strRole === SROLE_SHORT && (strOverflow || strLen + (j - i) > MAX_SHORT_CHARS)) {
        strOverflow = true;
        resetStrBuf();
        return j;
      }
      emitPiece(chunk.slice(i, j));
      return j;
    }
    const c = chunk.charCodeAt(i);
    if (strState === STR_ESC) {
      if (c === 117) {
        strUVal = 0;
        strState = STR_U1;
        return i + 1;
      }
      flushLoneHi();
      strState = STR_NORMAL;
      switch (c) {
        case 34:
          emitPiece('"');
          return i + 1;
        case 92:
          emitPiece("\\");
          return i + 1;
        case 47:
          emitPiece("/");
          return i + 1;
        case 98:
          emitPiece("\b");
          return i + 1;
        case 102:
          emitPiece("\f");
          return i + 1;
        case 110:
          emitPiece("\n");
          return i + 1;
        case 114:
          emitPiece("\r");
          return i + 1;
        case 116:
          emitPiece("\t");
          return i + 1;
        default:
          failed = true;
          return len;
      }
    }
    const h = hexVal(c);
    if (h < 0) {
      failed = true;
      return len;
    }
    strUVal = (strUVal << 4) | h;
    if (strState < STR_U4) {
      strState += 1;
      return i + 1;
    }
    strState = STR_NORMAL;
    handleUnicodeCodeUnit(strUVal);
    return i + 1;
  };

  const finishNumber = (): void => {
    if (
      numState === NUM_SIGN ||
      numState === NUM_DOT ||
      numState === NUM_EXP_SIGN ||
      numState === NUM_EXP_FIRST
    ) {
      failed = true;
      return;
    }
    if (!numPlain) lexicalError = true;
    tokMode = TOK_VALUE;
    attachValue(numVal);
  };

  const stepNumber = (c: number): boolean => {
    const isDigit = c >= 48 && c <= 57;
    if (numState === NUM_SIGN) {
      if (c === 48) {
        numState = NUM_ZERO;
        return true;
      }
      if (c >= 49 && c <= 57) {
        numState = NUM_INT;
        return true;
      }
      failed = true;
      return true;
    }
    if (numState === NUM_ZERO) {
      if (c === 46) {
        numPlain = false;
        numState = NUM_DOT;
        return true;
      }
      if (c === 101 || c === 69) {
        numPlain = false;
        numState = NUM_EXP_SIGN;
        return true;
      }
      if (isDigit) {
        failed = true;
        return true;
      }
      finishNumber();
      return false;
    }
    if (numState === NUM_INT) {
      if (isDigit) {
        if (numPlain) {
          const next = numVal * 10 + (c - 48);
          numVal = next <= Number.MAX_SAFE_INTEGER ? next : Number.MAX_SAFE_INTEGER + 1;
        }
        return true;
      }
      if (c === 46) {
        numPlain = false;
        numState = NUM_DOT;
        return true;
      }
      if (c === 101 || c === 69) {
        numPlain = false;
        numState = NUM_EXP_SIGN;
        return true;
      }
      finishNumber();
      return false;
    }
    if (numState === NUM_DOT) {
      if (isDigit) {
        numState = NUM_FRAC;
        return true;
      }
      failed = true;
      return true;
    }
    if (numState === NUM_FRAC) {
      if (isDigit) return true;
      if (c === 101 || c === 69) {
        numState = NUM_EXP_SIGN;
        return true;
      }
      finishNumber();
      return false;
    }
    if (numState === NUM_EXP_SIGN) {
      if (c === 43 || c === 45) {
        numState = NUM_EXP_FIRST;
        return true;
      }
      if (isDigit) {
        numState = NUM_EXP;
        return true;
      }
      failed = true;
      return true;
    }
    if (numState === NUM_EXP_FIRST) {
      if (isDigit) {
        numState = NUM_EXP;
        return true;
      }
      failed = true;
      return true;
    }
    if (isDigit) return true;
    finishNumber();
    return false;
  };

  const childRole = (parent: ContainerFrame, isObj: boolean): ContainerRole => {
    if (materialize) return "mat";
    if (parent.role === "root") {
      if (isObj && parent.curKey === "cursor") return "cursor";
      if (isObj && parent.curKey === "item") return "item";
      if (!isObj && parent.curKey === "items") return "items";
      if (!isObj && parent.curKey === "questions") return "questions";
      return "skip";
    }
    if (parent.role === "items" && isObj) return "streamItem";
    if (parent.role === "questions" && isObj) return "question";
    return "skip";
  };

  const startValue = (c: number): void => {
    const top = stack[stack.length - 1];
    if (!top) {
      if (c === 123 && !rootDone) {
        pushContainer("obj", materialize ? "mat" : "root");
      } else {
        failed = true;
      }
      return;
    }
    if (c === 123) {
      pushContainer("obj", childRole(top, true));
    } else if (c === 91) {
      pushContainer("arr", childRole(top, false));
    } else if (c === 34) {
      startString(false);
    } else if (c === 116) {
      tokMode = TOK_LIT;
      litTarget = "true";
      litPos = 1;
      litVal = true;
    } else if (c === 102) {
      tokMode = TOK_LIT;
      litTarget = "false";
      litPos = 1;
      litVal = false;
    } else if (c === 110) {
      tokMode = TOK_LIT;
      litTarget = "null";
      litPos = 1;
      litVal = null;
    } else if (c === 45) {
      tokMode = TOK_NUM;
      numState = NUM_SIGN;
      numVal = 0;
      numPlain = false;
    } else if (c === 48) {
      tokMode = TOK_NUM;
      numState = NUM_ZERO;
      numVal = 0;
      numPlain = true;
    } else if (c >= 49 && c <= 57) {
      tokMode = TOK_NUM;
      numState = NUM_INT;
      numVal = c - 48;
      numPlain = true;
    } else {
      failed = true;
    }
  };

  const stepValue = (c: number): void => {
    if (c === 32 || c === 9) return;
    const top = stack[stack.length - 1];
    if (!top) {
      startValue(c);
      return;
    }
    switch (top.expect) {
      case OBJ_KEY_OR_END:
        if (c === 125) closeContainer("obj");
        else if (c === 34) startString(true);
        else failed = true;
        break;
      case OBJ_KEY:
        if (c === 34) startString(true);
        else failed = true;
        break;
      case OBJ_COLON:
        if (c === 58) top.expect = OBJ_VAL;
        else failed = true;
        break;
      case OBJ_VAL:
        startValue(c);
        break;
      case OBJ_COMMA_OR_END:
        if (c === 44) top.expect = OBJ_KEY;
        else if (c === 125) closeContainer("obj");
        else failed = true;
        break;
      case ARR_VAL_OR_END:
        if (c === 93) closeContainer("arr");
        else startValue(c);
        break;
      case ARR_VAL:
        startValue(c);
        break;
      case ARR_COMMA_OR_END:
        if (c === 44) top.expect = ARR_VAL;
        else if (c === 93) closeContainer("arr");
        else failed = true;
        break;
      default:
        failed = true;
        break;
    }
  };

  return {
    bytes(): number {
      return totalBytes;
    },
    feed(chunk: string, isFinal: boolean): StreamFeedResult {
      turnReqParts.length = 0;
      if (!failed) {
        if (chunk.includes("\r") || chunk.includes("\n")) {
          failed = true;
        } else {
          totalBytes += utf8ByteLen(chunk);
          if (totalBytes > MAX_FRAME_BYTES) failed = true;
        }
      }
      let i = 0;
      const len = chunk.length;
      while (!failed && i < len) {
        if (tokMode === TOK_STR) {
          i = stepString(chunk, i);
          continue;
        }
        const c = chunk.charCodeAt(i);
        if (tokMode === TOK_NUM) {
          if (stepNumber(c)) i += 1;
          continue;
        }
        if (tokMode === TOK_LIT) {
          if (c !== litTarget.charCodeAt(litPos)) {
            failed = true;
            break;
          }
          litPos += 1;
          i += 1;
          if (litPos === litTarget.length) {
            tokMode = TOK_VALUE;
            attachValue(litVal);
          }
          continue;
        }
        stepValue(c);
        i += 1;
      }
      const reqChunk =
        turnReqParts.length === 0
          ? ""
          : turnReqParts.length === 1
            ? (turnReqParts[0] ?? "")
            : turnReqParts.join("");
      turnReqParts.length = 0;
      if (!isFinal) {
        if (tokMode === TOK_STR) {
          if (strHasSingle) strSingle = detachStr(strSingle);
          for (let k = 0; k < strParts.length; k += 1) {
            const p = strParts[k];
            if (p !== undefined && p.length > 16) strParts[k] = detachStr(p);
          }
        }
        return { ok: !failed, done: false, reqChunk, root: undefined, cursorMeta: undefined };
      }
      if (!failed && tokMode === TOK_NUM) finishNumber();
      const ok =
        !failed &&
        !lexicalError &&
        totalBytes > 0 &&
        totalBytes <= MAX_FRAME_BYTES &&
        rootDone &&
        stack.length === 0 &&
        tokMode === TOK_VALUE &&
        rootVal !== undefined;
      return {
        ok,
        done: true,
        reqChunk,
        root: ok ? rootVal : undefined,
        cursorMeta:
          ok && hasCursorObj
            ? {
                epoch: cursorEpoch,
                offset: cursorOffset,
                matched: cursorEpochMatched,
                oversized: cursorEpochOversized,
              }
            : undefined,
      };
    },
  };
}

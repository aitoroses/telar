import { NUM_BAD, NUM_END, NumberLexer } from "./conversation-stream-number.js";
import {
  FMT_PREFIX,
  MAX_DEPTH,
  MAX_EPOCH_ESCAPED_BYTES,
  MAX_FRAME_BYTES,
  MAX_SHORT_CHARS,
  OBJ_COLON,
  OBJ_COMMA_OR_END,
  OBJ_KEY,
  OBJ_KEY_OR_END,
  OBJ_VAL,
  ARR_COMMA_OR_END,
  ARR_VAL,
  ARR_VAL_OR_END,
  SROLE_BINDING,
  SROLE_COLLECT,
  SROLE_EPOCH,
  SROLE_FORMAT,
  SROLE_ID_CHECK,
  SROLE_REQ_ID,
  SROLE_SHORT,
  SROLE_SKIP,
  SROLE_TEXT_CHECK,
  STR_ESC,
  STR_NORMAL,
  STR_U1,
  STR_U4,
  TOK_LIT,
  TOK_NUM,
  TOK_STR,
  TOK_VALUE,
  StrBuf,
  admitStreamItem,
  attachStreamItemField,
  bindingField,
  clearList,
  defineOwn,
  detachStr,
  hexVal,
  isObjRec,
  isSafeCount,
  isValidStreamQuestion,
  itemKeyBit,
  jsonEscapedUnitBytes,
  utf8ByteLen,
  type ContainerFrame,
  type ContainerRole,
  type StreamFeedResult,
  type StreamParserOptions,
  type StreamingJsonParser,
} from "./conversation-stream-support.js";

export type {
  StreamBindingTarget,
  StreamCursorMeta,
  StreamFeedResult,
  StreamParserOptions,
  StreamingJsonParser,
} from "./conversation-stream-support.js";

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

  const num = new NumberLexer();

  let strIsKey = false;
  let strRole = SROLE_COLLECT;
  let strState = STR_NORMAL;
  let strUVal = 0;
  let strPendingHi = 0;
  let strWellFormed = true;
  let strNonBlank = false;
  const strBuf = new StrBuf();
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

  const pushContainer = (kind: "obj" | "arr", role: ContainerRole): void => {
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
      list:
        role === "items"
          ? {
              itemCount: 0,
              prevOrder: -1,
              itemIds: new Set(),
              itemPrefixed: new Set(),
              itemPrefix: "",
              prevItemId: "",
            }
          : undefined,
      cell:
        role === "streamItem"
          ? { seenMask: 0, sId: "", sOrder: -1, sRev: -1, sRoleOk: false, sTextOk: false }
          : undefined,
    });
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
    if (!parent || parent.role !== "items" || parent.list === undefined) {
      failed = true;
      return;
    }
    if (!admitStreamItem(top, parent.list)) parent.valid = false;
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
      if (top.list !== undefined) clearList(top.list);
      attachValue(top.valid ? [] : null);
    } else {
      attachValue(top.kind === "obj" ? {} : []);
    }
  };

  const emitPiece = (piece: string): void => {
    if (piece.length === 0) return;
    switch (strRole) {
      case SROLE_COLLECT:
        strBuf.push(piece);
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
            strBuf.reset();
          } else {
            strBuf.push(piece);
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
            strBuf.reset();
          } else {
            strEscBytes += addedEsc;
            strBuf.push(piece);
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
      strBuf.push(String.fromCharCode(hi));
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
    strBuf.reset();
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
      const key = strBuf.take();
      const top = stack[stack.length - 1];
      if (!top || top.kind !== "obj") {
        failed = true;
        return;
      }
      if (top.role === "streamItem") {
        const bit = itemKeyBit(key);
        if (bit !== 0) {
          if (top.cell !== undefined && (top.cell.seenMask & bit) !== 0) lexicalError = true;
          else if (top.cell !== undefined) top.cell.seenMask |= bit;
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
        val = strBuf.take();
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
        val = strOverflow || !strWellFormed ? "" : strBuf.take();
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
        cursorEpoch = strOverflow ? "" : detachStr(strBuf.take());
        val = strWellFormed && strNonBlank ? "x" : "";
        break;
      default:
        val = "x";
        break;
    }
    strBuf.reset();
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
      if (strRole === SROLE_COLLECT) strBuf.push(String.fromCharCode(u));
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
            if (code >= 33 && code <= 127) {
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
        strBuf.reset();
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
    if (!num.canEnd()) {
      failed = true;
      return;
    }
    if (!num.plain) lexicalError = true;
    tokMode = TOK_VALUE;
    attachValue(num.val);
  };

  const stepNumber = (c: number): boolean => {
    const r = num.step(c);
    if (r === NUM_BAD) {
      failed = true;
      return true;
    }
    if (r === NUM_END) {
      finishNumber();
      return false;
    }
    return true;
  };

  const childRole = (parent: ContainerFrame, isObj: boolean): ContainerRole => {
    if (parent.role === "skip" || stack.length >= MAX_DEPTH) return "skip";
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
      num.start(c);
    } else if (c === 48) {
      tokMode = TOK_NUM;
      num.start(c);
    } else if (c >= 49 && c <= 57) {
      tokMode = TOK_NUM;
      num.start(c);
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
          strBuf.detach();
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

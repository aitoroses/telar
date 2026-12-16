import {
  CONVERSATION_FORMAT,
  type ConversationBinding,
  type ConversationDirection,
  readConversationBinding,
} from "./conversation.js";
import {
  type DigestState,
  finishDigestWords,
  formatDigestWords,
  newDigest,
  updateDigestUnit,
} from "./std/claude-transcript-stage.js";

const MAX_FRAME_BYTES = 1_048_576;
const FORMAT_PREFIX = "telar.conversation/";
const MAX_SMALL = 32;
const RE_STOP_ASCII = /[^\x21\x23-\x5b\x5d-\x7f]/g;
const RE_STOP_2BYTE = /[^\u0080-\u009f\u00a1-\u07ff]/g;
const RE_STOP_3BYTE =
  /[^\u0800-\u167f\u1681-\u1fff\u200b-\u2027\u202a-\u202e\u2030-\u205e\u2060-\u2fff\u3001-\ud7ff\ue000-\ufefe\uff00-\uffff]/g;

const ERRORS = new Set([
  "INVALID_FRAME",
  "UNSUPPORTED_VERSION",
  "WRONG_DIRECTION",
  "STALE_BINDING",
  "CAPABILITY_UNAVAILABLE",
  "CONFLICT",
  "REFUSED",
]);

const PENDING_STATES = new Set(["pending", "executing", "refused", "indeterminate"]);

const ROOT_BIT: Readonly<Record<string, number>> = {
  format: 1 << 0,
  kind: 1 << 1,
  instance: 1 << 2,
  surface: 1 << 3,
  seat: 1 << 4,
  generation: 1 << 5,
  requestId: 1 << 6,
  cursor: 1 << 7,
  items: 1 << 8,
  complete: 1 << 9,
  item: 1 << 10,
  state: 1 << 11,
  attemptId: 1 << 12,
  workId: 1 << 13,
  questions: 1 << 14,
  code: 1 << 15,
  text: 1 << 16,
  askId: 1 << 17,
};

const HEAD_MASK =
  (ROOT_BIT["format"] ?? 0) |
  (ROOT_BIT["kind"] ?? 0) |
  (ROOT_BIT["instance"] ?? 0) |
  (ROOT_BIT["surface"] ?? 0) |
  (ROOT_BIT["seat"] ?? 0) |
  (ROOT_BIT["generation"] ?? 0);

const bitOf = (k: string): number => ROOT_BIT[k] ?? 0;

const maskOf = (...ks: readonly string[]): number => {
  let m = 0;
  for (const k of ks) m |= bitOf(k);
  return m;
};

type KindDirs = {
  readonly host: boolean;
  readonly client: boolean;
};

const KIND_DIRS: Readonly<Record<string, KindDirs>> = {
  focus: { host: true, client: false },
  snapshot: { host: true, client: false },
  upsert: { host: true, client: false },
  activity: { host: true, client: false },
  status: { host: true, client: false },
  inbox: { host: true, client: false },
  error: { host: true, client: true },
  register: { host: false, client: true },
  ack: { host: false, client: true },
  submit: { host: false, client: true },
  interrupt: { host: false, client: true },
  "request-status": { host: false, client: true },
  reply: { host: false, client: true },
};

const isJsonWs = (c: number): boolean => c === 0x20 || c === 0x09;

const isJsTrimWs = (c: number): boolean =>
  c === 0x20 ||
  (c >= 0x09 && c <= 0x0d) ||
  c === 0xa0 ||
  c === 0x1680 ||
  (c >= 0x2000 && c <= 0x200a) ||
  c === 0x2028 ||
  c === 0x2029 ||
  c === 0x202f ||
  c === 0x205f ||
  c === 0x3000 ||
  c === 0xfeff;

const hexVal = (c: number): number => {
  if (c >= 0x30 && c <= 0x39) return c - 0x30;
  if (c >= 0x61 && c <= 0x66) return c - 0x61 + 10;
  if (c >= 0x41 && c <= 0x46) return c - 0x41 + 10;
  return -1;
};

const mappedEsc = (c: number): number => {
  if (c === 0x22) return 0x22;
  if (c === 0x5c) return 0x5c;
  if (c === 0x2f) return 0x2f;
  if (c === 0x62) return 0x08;
  if (c === 0x66) return 0x0c;
  if (c === 0x6e) return 0x0a;
  if (c === 0x72) return 0x0d;
  if (c === 0x74) return 0x09;
  return -1;
};

const StrKind = {
  Key: 0,
  Skip: 1,
  Format: 2,
  Small: 3,
  Binding: 4,
  Id: 5,
  Text: 6,
  ItemId: 7,
} as const;
type StrKind = (typeof StrKind)[keyof typeof StrKind];

const CtxKind = {
  ObjKeyOrEnd: 1,
  ObjKeyOnly: 2,
  ObjColon: 3,
  ObjVal: 4,
  ObjCommaOrEnd: 5,
  ArrValOrEnd: 6,
  ArrValOnly: 7,
  ArrCommaOrEnd: 8,
} as const;
type CtxKind = (typeof CtxKind)[keyof typeof CtxKind];

const PathKind = {
  Root: 0,
  Cursor: 1,
  Item: 2,
  ItemsArr: 3,
  QuestionsArr: 4,
  Question: 5,
  Other: 6,
} as const;
type PathKind = (typeof PathKind)[keyof typeof PathKind];

interface FrameCtx {
  kind: CtxKind;
  path: PathKind;
  key: string;
  keys: Set<string> | undefined;
}

interface CursorAccum {
  valid: boolean;
  hasEpoch: boolean;
  hasOffset: boolean;
  extra: boolean;
}

interface ItemAccum {
  valid: boolean;
  hasId: boolean;
  idDigest: string;
  hasOrder: boolean;
  order: number;
  hasRev: boolean;
  hasRole: boolean;
  hasText: boolean;
  extra: boolean;
}

interface QuestionAccum {
  valid: boolean;
  hasId: boolean;
  hasQuestion: boolean;
  extra: boolean;
}

const freshCursor = (): CursorAccum => ({
  valid: true,
  hasEpoch: false,
  hasOffset: false,
  extra: false,
});

const freshItem = (): ItemAccum => ({
  valid: true,
  hasId: false,
  idDigest: "",
  hasOrder: false,
  order: -1,
  hasRev: false,
  hasRole: false,
  hasText: false,
  extra: false,
});

const freshQuestion = (): QuestionAccum => ({
  valid: true,
  hasId: false,
  hasQuestion: false,
  extra: false,
});

export interface ConversationFrameValidator {
  readonly codeUnits: number;
  readonly utf8Bytes: number;
  feed(chunk: string): boolean;
  finish(): 0 | 1 | 2 | 3 | 4;
}

class StreamFrameValidator implements ConversationFrameValidator {
  private readonly wantBinding: ConversationBinding | undefined;
  private readonly direction: ConversationDirection;

  codeUnits = 0;
  utf8Bytes = 0;
  private rawPendingHi = false;
  private syntaxErr = false;
  private started = false;
  private finishedRoot = false;
  private stack: FrameCtx[] = [];

  private inStr = false;
  private strEsc = false;
  private strHexNeed = 0;
  private strHexVal = 0;
  private strKind: StrKind = StrKind.Skip;
  private strTarget = "";
  private strPos = 0;
  private strMatch = true;
  private strSmall = "";
  private strSmallOverflow = false;
  private strHasNonWs = false;
  private strDecPendingHi = false;
  private strLoneSurr = false;
  private strDigest: DigestState | undefined = undefined;
  private strKeyLen = 0;
  private strFmtPrefixOk = true;
  private strFmtDigits = 0;
  private strFmtAllDigits = true;
  private strTargetField = "";

  private inNum = false;
  private numFirstZero = false;
  private numVal = 0;
  private numSafe = true;

  private litTarget = "";
  private litPos = 0;

  private rootMask = 0;
  private unknownRootKey = false;
  private formatExact = false;
  private formatUnsupported = false;
  private kindVal: string | undefined = undefined;
  private bindMatch: Record<keyof ConversationBinding, boolean> = {
    instance: false,
    surface: false,
    seat: false,
    generation: false,
  };
  private reqIdOk = false;
  private cursorOk = false;
  private completeOk = false;
  private itemOk = false;
  private itemsOk = false;
  private stateVal: string | undefined = undefined;
  private attemptIdOk = false;
  private workIdOk = false;
  private questionsOk = false;
  private codeVal: string | undefined = undefined;
  private textIdOk = false;
  private askIdOk = false;

  private curCursor: CursorAccum | undefined = undefined;
  private curItem: ItemAccum | undefined = undefined;
  private curQuestion: QuestionAccum | undefined = undefined;
  private itemsValid = true;
  private itemsPrevOrder = -1;
  private itemsSeenIds: Set<string> | undefined = undefined;
  private questionsValid = true;

  constructor(binding: ConversationBinding, direction: ConversationDirection) {
    this.wantBinding = readConversationBinding(binding);
    this.direction = direction;
  }

  feed(chunk: string): boolean {
    this.codeUnits += chunk.length;
    if (this.syntaxErr) {
      for (let i = 0; i < chunk.length; i += 1) {
        if (!this.accountRawUnit(chunk.charCodeAt(i)) && this.utf8Bytes > MAX_FRAME_BYTES) {
          return false;
        }
      }
      return this.utf8Bytes <= MAX_FRAME_BYTES;
    }
    for (let i = 0; i < chunk.length; i += 1) {
      const c = chunk.charCodeAt(i);
      if (!this.accountRawUnit(c)) {
        this.syntaxErr = true;
        if (this.utf8Bytes > MAX_FRAME_BYTES) return false;
        continue;
      }
      if (this.syntaxErr) continue;
      if (this.inStr && !this.strEsc && this.strHexNeed === 0) {
        const next = this.fastPlainStr(chunk, i);
        if (next < 0) {
          this.syntaxErr = true;
          return false;
        }
        if (next > i) {
          i = next - 1;
          continue;
        }
      }
      if (!this.stepCode(c)) {
        this.syntaxErr = true;
      }
    }
    return this.utf8Bytes <= MAX_FRAME_BYTES;
  }

  private accountRawUnit(c: number): boolean {
    if (c === 0x0a || c === 0x0d) return false;
    if (this.rawPendingHi) {
      if (c >= 0xdc00 && c <= 0xdfff) {
        this.rawPendingHi = false;
        this.utf8Bytes += 4;
        return this.utf8Bytes <= MAX_FRAME_BYTES;
      }
      return false;
    }
    if (c >= 0xd800 && c <= 0xdbff) {
      this.rawPendingHi = true;
      return true;
    }
    if (c >= 0xdc00 && c <= 0xdfff) return false;
    this.utf8Bytes += c < 0x80 ? 1 : c < 0x800 ? 2 : 3;
    return this.utf8Bytes <= MAX_FRAME_BYTES;
  }

  private fastPlainStr(chunk: string, start: number): number {
    if (
      this.strKind !== StrKind.Id &&
      this.strKind !== StrKind.Text &&
      this.strKind !== StrKind.Skip
    ) {
      return start;
    }
    if (this.strDecPendingHi) return start;
    const c = chunk.charCodeAt(start);
    let re: RegExp;
    let width: number;
    if (c >= 0x21 && c < 0x80 && c !== 0x22 && c !== 0x5c) {
      re = RE_STOP_ASCII;
      width = 1;
    } else if (c >= 0x80 && c < 0x800 && c !== 0xa0) {
      re = RE_STOP_2BYTE;
      width = 2;
    } else if (c >= 0x800 && (c < 0xd800 || c > 0xdfff) && !isJsTrimWs(c)) {
      re = RE_STOP_3BYTE;
      width = 3;
    } else {
      return start;
    }
    re.lastIndex = start + 1;
    const hit = re.exec(chunk);
    const end = hit ? hit.index : chunk.length;
    const extra = end - start - 1;
    if (extra > 0) {
      this.utf8Bytes += extra * width;
      if (this.utf8Bytes > MAX_FRAME_BYTES) return -1;
    }
    this.strHasNonWs = true;
    return end;
  }

  private stepCode(c: number): boolean {
    if (this.inStr) return this.stepStr(c);
    if (this.inNum) return this.stepNum(c);
    if (this.litTarget.length > 0) return this.stepLit(c);
    if (isJsonWs(c)) return true;
    if (!this.started) {
      if (c !== 0x7b) return false;
      this.started = true;
      this.stack.push({ kind: CtxKind.ObjKeyOrEnd, path: PathKind.Root, key: "", keys: new Set() });
      return true;
    }
    const top = this.stack[this.stack.length - 1];
    if (!top) return false;
    return this.stepToken(top, c);
  }

  private stepToken(top: FrameCtx, c: number): boolean {
    if (top.kind === CtxKind.ObjKeyOrEnd) {
      if (c === 0x7d) return this.closeObj();
      if (c !== 0x22) return false;
      this.beginStr(StrKind.Key, "", "");
      return true;
    }
    if (top.kind === CtxKind.ObjKeyOnly) {
      if (c !== 0x22) return false;
      this.beginStr(StrKind.Key, "", "");
      return true;
    }
    if (top.kind === CtxKind.ObjColon) {
      if (c !== 0x3a) return false;
      top.kind = CtxKind.ObjVal;
      return true;
    }
    if (top.kind === CtxKind.ObjCommaOrEnd) {
      if (c === 0x7d) return this.closeObj();
      if (c !== 0x2c) return false;
      top.kind = CtxKind.ObjKeyOnly;
      return true;
    }
    if (top.kind === CtxKind.ArrCommaOrEnd) {
      if (c === 0x5d) return this.closeArr();
      if (c !== 0x2c) return false;
      top.kind = CtxKind.ArrValOnly;
      return true;
    }
    if (top.kind === CtxKind.ArrValOrEnd && c === 0x5d) return this.closeArr();
    return this.startValue(top, c);
  }

  private advanceAfterVal(top: FrameCtx): void {
    if (top.kind === CtxKind.ObjVal) top.kind = CtxKind.ObjCommaOrEnd;
    else if (top.kind === CtxKind.ArrValOrEnd || top.kind === CtxKind.ArrValOnly) {
      top.kind = CtxKind.ArrCommaOrEnd;
    }
  }

  private startValue(top: FrameCtx, c: number): boolean {
    if (c === 0x22) {
      this.advanceAfterVal(top);
      this.beginValueStr(top);
      return true;
    }
    if (c === 0x7b) {
      if (this.stack.length >= 512) return false;
      this.advanceAfterVal(top);
      const childPath = this.childObjPath(top);
      this.stack.push({ kind: CtxKind.ObjKeyOrEnd, path: childPath, key: "", keys: new Set() });
      return true;
    }
    if (c === 0x5b) {
      if (this.stack.length >= 512) return false;
      this.advanceAfterVal(top);
      const childPath = this.childArrPath(top);
      this.stack.push({ kind: CtxKind.ArrValOrEnd, path: childPath, key: "", keys: undefined });
      return true;
    }
    if (c >= 0x30 && c <= 0x39) {
      this.advanceAfterVal(top);
      this.inNum = true;
      this.numFirstZero = c === 0x30;
      this.numVal = c - 0x30;
      this.numSafe = true;
      return true;
    }
    if (c === 0x74 || c === 0x66 || c === 0x6e) {
      this.advanceAfterVal(top);
      this.litTarget = c === 0x74 ? "true" : c === 0x66 ? "false" : "null";
      this.litPos = 1;
      return true;
    }
    return false;
  }

  private childObjPath(top: FrameCtx): PathKind {
    if (top.path === PathKind.Root && top.key === "cursor") {
      this.curCursor = freshCursor();
      return PathKind.Cursor;
    }
    if (top.path === PathKind.Root && top.key === "item") {
      this.curItem = freshItem();
      return PathKind.Item;
    }
    if (top.path === PathKind.ItemsArr) {
      this.curItem = freshItem();
      return PathKind.Item;
    }
    if (top.path === PathKind.QuestionsArr) {
      this.curQuestion = freshQuestion();
      return PathKind.Question;
    }
    this.markInvalidNested(top);
    return PathKind.Other;
  }

  private childArrPath(top: FrameCtx): PathKind {
    if (top.path === PathKind.Root && top.key === "items") {
      this.itemsValid = true;
      this.itemsPrevOrder = -1;
      this.itemsSeenIds = new Set();
      return PathKind.ItemsArr;
    }
    if (top.path === PathKind.Root && top.key === "questions") {
      this.questionsValid = true;
      return PathKind.QuestionsArr;
    }
    this.markInvalidNested(top);
    return PathKind.Other;
  }

  private markInvalidNested(top: FrameCtx): void {
    if (top.path === PathKind.Cursor && this.curCursor) this.curCursor.valid = false;
    else if (top.path === PathKind.Item && this.curItem) this.curItem.valid = false;
    else if (top.path === PathKind.ItemsArr) this.itemsValid = false;
    else if (top.path === PathKind.QuestionsArr) this.questionsValid = false;
    else if (top.path === PathKind.Question && this.curQuestion) this.curQuestion.valid = false;
  }

  private beginStr(kind: StrKind, target: string, field: string): void {
    this.inStr = true;
    this.strEsc = false;
    this.strHexNeed = 0;
    this.strHexVal = 0;
    this.strKind = kind;
    this.strTarget = target;
    this.strTargetField = field;
    this.strPos = 0;
    this.strMatch = true;
    this.strSmall = "";
    this.strSmallOverflow = false;
    this.strHasNonWs = false;
    this.strDecPendingHi = false;
    this.strLoneSurr = false;
    this.strDigest = kind === StrKind.ItemId ? newDigest() : undefined;
    this.strKeyLen = 0;
    this.strFmtPrefixOk = true;
    this.strFmtDigits = 0;
    this.strFmtAllDigits = true;
  }

  private beginValueStr(top: FrameCtx): void {
    if (top.path === PathKind.Root) {
      const k = top.key;
      if (k === "format") return this.beginStr(StrKind.Format, "", k);
      if (k === "kind" || k === "state" || k === "code") return this.beginStr(StrKind.Small, "", k);
      if (k === "instance" || k === "surface" || k === "seat" || k === "generation") {
        const target = this.wantBinding ? this.wantBinding[k] : "";
        return this.beginStr(StrKind.Binding, target, k);
      }
      if (
        k === "requestId" ||
        k === "attemptId" ||
        k === "workId" ||
        k === "askId" ||
        k === "text"
      ) {
        return this.beginStr(StrKind.Id, "", k);
      }
      return this.beginStr(StrKind.Skip, "", "");
    }
    if (top.path === PathKind.Cursor && top.key === "epoch") {
      return this.beginStr(StrKind.Id, "", "epoch");
    }
    if (top.path === PathKind.Item) {
      if (top.key === "id") return this.beginStr(StrKind.ItemId, "", "id");
      if (top.key === "role") return this.beginStr(StrKind.Small, "", "role");
      if (top.key === "text") return this.beginStr(StrKind.Text, "", "text");
      if (this.curItem) this.curItem.valid = false;
      return this.beginStr(StrKind.Skip, "", "");
    }
    if (top.path === PathKind.Question) {
      if (top.key === "id") return this.beginStr(StrKind.Id, "", "id");
      if (top.key === "question") return this.beginStr(StrKind.Text, "", "question");
      if (this.curQuestion) this.curQuestion.valid = false;
      return this.beginStr(StrKind.Skip, "", "");
    }
    this.markInvalidNested(top);
    this.beginStr(StrKind.Skip, "", "");
  }

  private emitDecodedUnit(u: number): void {
    if (this.strDecPendingHi) {
      if (u >= 0xdc00 && u <= 0xdfff) {
        this.strDecPendingHi = false;
      } else {
        this.strLoneSurr = true;
        this.strDecPendingHi = u >= 0xd800 && u <= 0xdbff;
      }
    } else if (u >= 0xd800 && u <= 0xdbff) {
      this.strDecPendingHi = true;
    } else if (u >= 0xdc00 && u <= 0xdfff) {
      this.strLoneSurr = true;
    }
    if (!this.strHasNonWs && !isJsTrimWs(u)) this.strHasNonWs = true;

    if (
      this.strKind === StrKind.Skip ||
      this.strKind === StrKind.Id ||
      this.strKind === StrKind.Text
    ) {
      return;
    }
    if (this.strKind === StrKind.ItemId) {
      if (this.strDigest) updateDigestUnit(this.strDigest, u);
      return;
    }
    if (this.strKind === StrKind.Key) {
      this.strKeyLen += 1;
      if (!this.strSmallOverflow && this.strSmall.length < MAX_SMALL) {
        this.strSmall += String.fromCharCode(u);
      } else {
        if (!this.strSmallOverflow) {
          this.strSmallOverflow = true;
          this.strDigest = newDigest();
          for (let j = 0; j < this.strSmall.length; j += 1) {
            updateDigestUnit(this.strDigest, this.strSmall.charCodeAt(j));
          }
          this.strSmall = "";
        }
        if (this.strDigest) updateDigestUnit(this.strDigest, u);
      }
      return;
    }
    if (this.strKind === StrKind.Small) {
      if (!this.strSmallOverflow && this.strSmall.length < MAX_SMALL) {
        this.strSmall += String.fromCharCode(u);
      } else {
        this.strSmallOverflow = true;
      }
      return;
    }
    if (this.strKind === StrKind.Binding) {
      if (this.strMatch) {
        if (this.strPos >= this.strTarget.length || this.strTarget.charCodeAt(this.strPos) !== u) {
          this.strMatch = false;
        }
      }
      this.strPos += 1;
      return;
    }
    if (this.strKind === StrKind.Format) {
      if (this.strPos < FORMAT_PREFIX.length) {
        if (FORMAT_PREFIX.charCodeAt(this.strPos) !== u) this.strFmtPrefixOk = false;
      } else if (u >= 0x30 && u <= 0x39) {
        this.strFmtDigits += 1;
      } else {
        this.strFmtAllDigits = false;
      }
      if (!this.strSmallOverflow && this.strSmall.length < MAX_SMALL) {
        this.strSmall += String.fromCharCode(u);
      } else {
        this.strSmallOverflow = true;
      }
      this.strPos += 1;
    }
  }

  private stepStr(c: number): boolean {
    if (this.strHexNeed > 0) {
      const h = hexVal(c);
      if (h < 0) return false;
      this.strHexVal = (this.strHexVal << 4) | h;
      this.strHexNeed -= 1;
      if (this.strHexNeed === 0) this.emitDecodedUnit(this.strHexVal);
      return true;
    }
    if (this.strEsc) {
      this.strEsc = false;
      if (c === 0x75) {
        this.strHexNeed = 4;
        this.strHexVal = 0;
        return true;
      }
      const m = mappedEsc(c);
      if (m < 0) return false;
      this.emitDecodedUnit(m);
      return true;
    }
    if (c === 0x22) {
      this.inStr = false;
      return this.finishStr();
    }
    if (c === 0x5c) {
      this.strEsc = true;
      return true;
    }
    if (c < 0x20) return false;
    this.emitDecodedUnit(c);
    return true;
  }

  private finishStr(): boolean {
    if (this.strDecPendingHi) {
      this.strLoneSurr = true;
      this.strDecPendingHi = false;
    }
    const top = this.stack[this.stack.length - 1];
    if (!top) return false;
    if (this.strKind === StrKind.Key) {
      const token = this.strSmallOverflow
        ? `#L${this.strKeyLen}:${this.strDigest ? formatDigestWords(finishDigestWords(this.strDigest)) : ""}`
        : this.strSmall;
      if (!top.keys || top.keys.has(token)) return false;
      top.keys.add(token);
      top.key = this.strSmallOverflow ? "" : this.strSmall;
      top.kind = CtxKind.ObjColon;
      this.recordObjectKey(top, this.strSmallOverflow ? undefined : this.strSmall);
      return true;
    }
    const validText = !this.strLoneSurr;
    const validId = validText && this.strHasNonWs;
    this.applyStrValue(top, validText, validId);
    return true;
  }

  private recordObjectKey(top: FrameCtx, key: string | undefined): void {
    if (top.path === PathKind.Root) {
      const b = key !== undefined ? bitOf(key) : 0;
      if (b !== 0) this.rootMask |= b;
      else this.unknownRootKey = true;
      return;
    }
    if (top.path === PathKind.Cursor && this.curCursor) {
      if (key !== "epoch" && key !== "offset") this.curCursor.extra = true;
      return;
    }
    if (top.path === PathKind.Item && this.curItem) {
      if (
        key !== "id" &&
        key !== "order" &&
        key !== "revision" &&
        key !== "role" &&
        key !== "text"
      ) {
        this.curItem.extra = true;
      }
      return;
    }
    if (top.path === PathKind.Question && this.curQuestion) {
      if (key !== "id" && key !== "question") this.curQuestion.extra = true;
    }
  }

  private applyStrValue(top: FrameCtx, validText: boolean, validId: boolean): void {
    if (top.path === PathKind.Root) {
      const f = this.strTargetField;
      if (f === "format") {
        this.formatExact = !this.strSmallOverflow && this.strSmall === CONVERSATION_FORMAT;
        this.formatUnsupported =
          !this.formatExact && this.strFmtPrefixOk && this.strFmtAllDigits && this.strFmtDigits > 0;
      } else if (f === "kind") {
        this.kindVal = this.strSmallOverflow ? undefined : this.strSmall;
      } else if (f === "state") {
        this.stateVal = this.strSmallOverflow ? undefined : this.strSmall;
      } else if (f === "code") {
        this.codeVal = this.strSmallOverflow ? undefined : this.strSmall;
      } else if (f === "instance" || f === "surface" || f === "seat" || f === "generation") {
        this.bindMatch[f] =
          this.wantBinding !== undefined && this.strMatch && this.strPos === this.strTarget.length;
      } else if (f === "requestId") {
        this.reqIdOk = validId;
      } else if (f === "attemptId") {
        this.attemptIdOk = validId;
      } else if (f === "workId") {
        this.workIdOk = validId;
      } else if (f === "askId") {
        this.askIdOk = validId;
      } else if (f === "text") {
        this.textIdOk = validId;
      }
      return;
    }
    if (top.path === PathKind.Cursor && this.curCursor) {
      if (top.key === "epoch") {
        this.curCursor.hasEpoch = validId;
        if (!validId) this.curCursor.valid = false;
      } else {
        this.curCursor.valid = false;
      }
      return;
    }
    if (top.path === PathKind.Item && this.curItem) {
      if (top.key === "id") {
        this.curItem.hasId = validId;
        this.curItem.idDigest = this.strDigest
          ? formatDigestWords(finishDigestWords(this.strDigest))
          : "";
        if (!validId) this.curItem.valid = false;
      } else if (top.key === "role") {
        const ok =
          !this.strSmallOverflow && (this.strSmall === "user" || this.strSmall === "assistant");
        this.curItem.hasRole = ok;
        if (!ok) this.curItem.valid = false;
      } else if (top.key === "text") {
        this.curItem.hasText = validText;
        if (!validText) this.curItem.valid = false;
      } else {
        this.curItem.valid = false;
      }
      return;
    }
    if (top.path === PathKind.Question && this.curQuestion) {
      if (top.key === "id") {
        this.curQuestion.hasId = validId;
        if (!validId) this.curQuestion.valid = false;
      } else if (top.key === "question") {
        this.curQuestion.hasQuestion = validText;
        if (!validText) this.curQuestion.valid = false;
      } else {
        this.curQuestion.valid = false;
      }
    }
  }

  private stepNum(c: number): boolean {
    if (c >= 0x30 && c <= 0x39) {
      if (this.numFirstZero) return false;
      if (this.numSafe) {
        const next = this.numVal * 10 + (c - 0x30);
        if (Number.isSafeInteger(next)) this.numVal = next;
        else this.numSafe = false;
      }
      return true;
    }
    if (c === 0x2e || c === 0x65 || c === 0x45 || c === 0x2d || c === 0x2b) return false;
    this.inNum = false;
    this.applyNumValue();
    return this.stepCode(c);
  }

  private applyNumValue(): void {
    const top = this.stack[this.stack.length - 1];
    if (!top) return;
    if (top.path === PathKind.Cursor && this.curCursor) {
      if (top.key === "offset" && this.numSafe) this.curCursor.hasOffset = true;
      else this.curCursor.valid = false;
      return;
    }
    if (top.path === PathKind.Item && this.curItem) {
      if (top.key === "order" && this.numSafe) {
        this.curItem.hasOrder = true;
        this.curItem.order = this.numVal;
      } else if (top.key === "revision" && this.numSafe) {
        this.curItem.hasRev = true;
      } else {
        this.curItem.valid = false;
      }
      return;
    }
    this.markInvalidNested(top);
  }

  private stepLit(c: number): boolean {
    if (this.litTarget.charCodeAt(this.litPos) !== c) return false;
    this.litPos += 1;
    if (this.litPos < this.litTarget.length) return true;
    const lit = this.litTarget;
    this.litTarget = "";
    this.litPos = 0;
    const top = this.stack[this.stack.length - 1];
    if (!top) return false;
    if (top.path === PathKind.Root && top.key === "complete") {
      this.completeOk = lit === "true" || lit === "false";
    } else {
      this.markInvalidNested(top);
    }
    return true;
  }

  private closeObj(): boolean {
    const popped = this.stack.pop();
    if (!popped) return false;
    if (popped.path === PathKind.Root) {
      this.finishedRoot = true;
      return true;
    }
    if (popped.path === PathKind.Cursor && this.curCursor) {
      const c = this.curCursor;
      this.curCursor = undefined;
      this.cursorOk = c.valid && !c.extra && c.hasEpoch && c.hasOffset;
      return true;
    }
    if (popped.path === PathKind.Item && this.curItem) {
      const it = this.curItem;
      this.curItem = undefined;
      const ok =
        it.valid && !it.extra && it.hasId && it.hasOrder && it.hasRev && it.hasRole && it.hasText;
      const parent = this.stack[this.stack.length - 1];
      if (parent?.path === PathKind.Root) {
        this.itemOk = ok;
      } else if (parent?.path === PathKind.ItemsArr) {
        if (
          !ok ||
          !this.itemsSeenIds ||
          it.order <= this.itemsPrevOrder ||
          this.itemsSeenIds.has(it.idDigest)
        ) {
          this.itemsValid = false;
        } else {
          this.itemsPrevOrder = it.order;
          this.itemsSeenIds.add(it.idDigest);
        }
      }
      return true;
    }
    if (popped.path === PathKind.Question && this.curQuestion) {
      const q = this.curQuestion;
      this.curQuestion = undefined;
      if (!q.valid || q.extra || !q.hasId || !q.hasQuestion) this.questionsValid = false;
      return true;
    }
    return true;
  }

  private closeArr(): boolean {
    const popped = this.stack.pop();
    if (!popped) return false;
    if (popped.path === PathKind.ItemsArr) {
      this.itemsOk = this.itemsValid;
      this.itemsSeenIds = undefined;
    } else if (popped.path === PathKind.QuestionsArr) {
      this.questionsOk = this.questionsValid;
    }
    return true;
  }

  finish(): 0 | 1 | 2 | 3 | 4 {
    if (
      this.syntaxErr ||
      this.rawPendingHi ||
      this.utf8Bytes === 0 ||
      this.utf8Bytes > MAX_FRAME_BYTES
    ) {
      return 1;
    }
    if (
      this.inStr ||
      this.inNum ||
      this.litTarget.length > 0 ||
      !this.finishedRoot ||
      this.stack.length > 0
    ) {
      return 1;
    }
    if (!this.formatExact) return this.formatUnsupported ? 2 : 1;
    const kind = this.kindVal;
    const dirs = kind !== undefined && Object.hasOwn(KIND_DIRS, kind) ? KIND_DIRS[kind] : undefined;
    if (!dirs || kind === undefined) return 1;
    const dirOk = this.direction === "host-to-client" ? dirs.host : dirs.client;
    if (!dirOk) return 3;
    if (
      !this.wantBinding ||
      !this.bindMatch.instance ||
      !this.bindMatch.surface ||
      !this.bindMatch.seat ||
      !this.bindMatch.generation
    ) {
      return 4;
    }
    if (this.unknownRootKey || (this.rootMask & HEAD_MASK) !== HEAD_MASK) return 1;
    return this.checkBody(kind) ? 0 : 1;
  }

  private checkBody(kind: string): boolean {
    const body = this.rootMask & ~HEAD_MASK;
    switch (kind) {
      case "focus":
      case "request-status":
        return body === maskOf("requestId") && this.reqIdOk;
      case "snapshot":
        return (
          body === maskOf("requestId", "cursor", "items", "complete") &&
          this.reqIdOk &&
          this.cursorOk &&
          this.itemsOk &&
          this.completeOk
        );
      case "upsert":
        return body === maskOf("cursor", "item") && this.cursorOk && this.itemOk;
      case "activity":
        if (body === maskOf("state")) return this.stateVal === "idle" || this.stateVal === "held";
        return (
          body === maskOf("state", "attemptId") && this.stateVal === "running" && this.attemptIdOk
        );
      case "status":
        if (body === maskOf("requestId", "state")) {
          return this.reqIdOk && this.stateVal !== undefined && PENDING_STATES.has(this.stateVal);
        }
        return (
          body === maskOf("requestId", "state", "workId") &&
          this.reqIdOk &&
          this.stateVal === "settled" &&
          this.workIdOk
        );
      case "inbox":
        return body === maskOf("questions") && this.questionsOk;
      case "error": {
        const codeOk = this.codeVal !== undefined && ERRORS.has(this.codeVal);
        if (this.direction === "host-to-client") {
          if (body === maskOf("code")) return codeOk;
          return body === maskOf("code", "requestId") && codeOk && this.reqIdOk;
        }
        return body === maskOf("code", "requestId") && codeOk && this.reqIdOk;
      }
      case "register":
        if (body === maskOf("requestId")) return this.reqIdOk;
        return body === maskOf("requestId", "cursor") && this.reqIdOk && this.cursorOk;
      case "ack":
        return body === maskOf("requestId", "cursor") && this.reqIdOk && this.cursorOk;
      case "submit":
        return body === maskOf("requestId", "text") && this.reqIdOk && this.textIdOk;
      case "interrupt":
        return body === maskOf("requestId", "attemptId") && this.reqIdOk && this.attemptIdOk;
      case "reply":
        return (
          body === maskOf("requestId", "askId", "text") &&
          this.reqIdOk &&
          this.askIdOk &&
          this.textIdOk
        );
      default:
        return false;
    }
  }
}

export const createConversationFrameValidator = (expected: {
  readonly binding: ConversationBinding;
  readonly direction: ConversationDirection;
}): ConversationFrameValidator => new StreamFrameValidator(expected.binding, expected.direction);

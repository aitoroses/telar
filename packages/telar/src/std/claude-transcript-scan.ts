import {
  CtxKind,
  type Frame,
  IgnoredParents,
  IndexNumber,
  type PendingBlock,
  type PendingMsg,
  RolePath,
  StrMode,
  isWs,
  isDigit,
  hexVal,
  hiddenBit,
  mappedEscape,
  escapedLenForCp,
  feedCodePoint,
  freshBlock,
  freshMsg,
} from "./claude-transcript-fields.js";
import {
  type DigestState,
  type HashAllowance,
  MAX_CHUNK_KEYS,
  MAX_KEY_BYTES,
  MAX_STAGED_BYTES,
  type StagedBlock,
  finishDigestWords,
  newDigest,
  notifyDigestObserver,
  notifyStageRetainedObserver,
  utf8ByteLen,
} from "./claude-transcript-stage.js";

export interface ScannedLine {
  readonly line: number;
  readonly role: "user" | "assistant";
  readonly uuid: string | undefined;
  readonly uuidPos: number;
  readonly primary: string | undefined;
  readonly primaryPos: number;
  readonly indexed: boolean;
  readonly blocks: (StagedBlock | undefined)[];
}

export class LineScanner {
  private readonly session: string;
  private readonly cwd: string;
  private lineStartByte: number;
  private bytePos: number;
  private failed = false;
  private started = false;
  private rootDone = false;
  private stack: Frame[] = [];
  private ignored = new IgnoredParents();
  private afterComma = false;
  private inStr = false;
  private strMode: StrMode = StrMode.Skip;
  private strStartByte = 0;
  private strEsc = false;
  private strHexNeed = 0;
  private strHexVal = 0;
  private strHighSurr = -1;
  private strLoneSurrogate = false;
  private strPendingRawHi = -1;
  private budgetBytes: number = MAX_STAGED_BYTES;
  private budgetExhausted = false;
  private strBuf = "";
  private strBufBytes = 0;
  private strBufCap = 0;
  private strOverflow = false;
  private strTarget = "";
  private strTargetPos = 0;
  private strTargetMatch = true;
  private bodyDigest: DigestState = newDigest();
  private bodyDecoded = 0;
  private bodyEscaped = 0;
  private litTarget = "";
  private litPos = 0;
  private inNum = false;
  private indexNumber: IndexNumber | undefined;
  private numState = 0;
  private topType: string | undefined = undefined;
  private sessionBad = false;
  private cwdBad = false;
  private hiddenMask = 0;
  private uuid: string | undefined = undefined;
  private uuidPos = 0;
  private uuidInvalid = false;
  private apiBlockIndex: number | undefined = undefined;
  private apiBlockInvalid = false;
  private msg: PendingMsg | undefined = undefined;
  private curBlock: PendingBlock | undefined = undefined;

  constructor(session: string, cwd: string, startByte: number) {
    this.session = session;
    this.cwd = cwd;
    this.lineStartByte = startByte;
    this.bytePos = startByte;
  }

  reset(startByte: number, budgetBytes: number = MAX_STAGED_BYTES): void {
    this.lineStartByte = startByte;
    this.bytePos = startByte;
    this.budgetBytes = Math.max(0, budgetBytes);
    this.budgetExhausted = false;
    this.failed = false;
    this.started = false;
    this.rootDone = false;
    this.stack = [];
    this.ignored = new IgnoredParents();
    this.afterComma = false;
    this.inStr = false;
    this.strEsc = false;
    this.strHexNeed = 0;
    this.strHighSurr = -1;
    this.strLoneSurrogate = false;
    this.strPendingRawHi = -1;
    this.strBuf = "";
    this.strBufBytes = 0;
    this.litTarget = "";
    this.litPos = 0;
    this.inNum = false;
    this.indexNumber = undefined;
    this.numState = 0;
    this.topType = undefined;
    this.sessionBad = false;
    this.cwdBad = false;
    this.hiddenMask = 0;
    this.uuid = undefined;
    this.uuidPos = 0;
    this.uuidInvalid = false;
    this.apiBlockIndex = undefined;
    this.apiBlockInvalid = false;
    this.msg = undefined;
    this.curBlock = undefined;
  }

  setBudget(budgetBytes: number): void {
    this.budgetBytes = Math.max(0, budgetBytes);
  }

  isBudgetExhausted(): boolean {
    return this.budgetExhausted;
  }

  private fixedRetainedBytes(): number {
    let bytes =
      this.strBufBytes +
      this.stack.length * 32 +
      (this.curBlock ? 48 : 0) +
      this.ignored.retainedBytes();
    if (this.topType !== undefined) bytes += utf8ByteLen(this.topType);
    if (this.uuid !== undefined) bytes += utf8ByteLen(this.uuid);
    if (this.msg) {
      if (this.msg.role !== undefined) bytes += utf8ByteLen(this.msg.role);
      if (this.msg.id !== undefined) bytes += utf8ByteLen(this.msg.id);
      if (this.msg.model !== undefined) bytes += utf8ByteLen(this.msg.model);
    }
    return bytes;
  }

  retainedBytes(): number {
    const blocks = this.msg ? this.msg.blocks.length : 0;
    return this.fixedRetainedBytes() + blocks * 48 + (blocks > 0 ? 16 : 0);
  }

  private dropBlocksOnOverflow(): void {
    if (!this.msg || this.msg.blockOverflow) return;
    notifyStageRetainedObserver();
    this.msg.blockOverflow = true;
    this.msg.blocks = [];
  }

  private ensureRoomForFixed(extraBytes: number): boolean {
    if (extraBytes <= 0) return true;
    if (this.retainedBytes() + extraBytes <= this.budgetBytes) return true;
    if (this.budgetBytes < MAX_STAGED_BYTES) {
      this.budgetExhausted = true;
      return false;
    }
    this.dropBlocksOnOverflow();
    if (this.retainedBytes() + extraBytes <= this.budgetBytes) return true;
    this.budgetExhausted = true;
    return false;
  }

  private pushScannedBlock(block: StagedBlock): boolean {
    if (!this.msg || this.msg.blockOverflow) return true;
    const nextCount = this.msg.blocks.length + 1;
    if (nextCount > MAX_CHUNK_KEYS) {
      this.dropBlocksOnOverflow();
      return true;
    }
    if (this.fixedRetainedBytes() + nextCount * 48 + 16 > this.budgetBytes) {
      if (this.budgetBytes < MAX_STAGED_BYTES) {
        this.budgetExhausted = true;
        return false;
      }
      this.dropBlocksOnOverflow();
      return true;
    }
    this.msg.blocks.push(block);
    return true;
  }

  feed(piece: string, allow: HashAllowance): boolean {
    if (this.failed) return false;
    const before = allow.used;
    try {
      for (let i = 0; i < piece.length; i += 1) {
        if (
          this.inStr &&
          !this.strEsc &&
          this.strHexNeed === 0 &&
          this.strPendingRawHi < 0 &&
          this.strHighSurr < 0
        ) {
          const next = this.feedAsciiString(piece, i, allow);
          if (next < 0) {
            this.failed = true;
            return false;
          }
          if (next > i) {
            i = next - 1;
            continue;
          }
        }
        const code = piece.charCodeAt(i);
        if (!this.stepCodeUnit(code, allow)) {
          this.failed = true;
          return false;
        }
      }
      return true;
    } finally {
      notifyDigestObserver(allow.used - before);
    }
  }

  private feedAsciiString(piece: string, start: number, allow: HashAllowance): number {
    let end = start;
    while (end < piece.length) {
      const c = piece.charCodeAt(end);
      if (c < 0x20 || c >= 0x80 || c === 0x22 || c === 0x5c) break;
      end += 1;
    }
    const n = end - start;
    if (n === 0) return start;
    if (this.strMode === StrMode.Skip) {
      this.bytePos += n;
      return end;
    }
    if (this.strMode === StrMode.Body) {
      const take = n <= allow.remaining ? n : allow.remaining;
      const d = this.bodyDigest;
      let { h1, h2, h3, h4, len } = d;
      const stop = start + take;
      for (let k = start; k < stop; k += 1) {
        const c = piece.charCodeAt(k);
        h1 = Math.imul(h1 ^ c, 0x01000193);
        h2 = Math.imul(h2 ^ (c + len), 0x85ebca6b);
        h3 = Math.imul(h3 ^ (c ^ (len << 5)), 0xc2b2ae35);
        h4 = Math.imul((h4 + c) ^ (h1 >>> 13), 0x27d4eb2d);
        len += 1;
      }
      d.h1 = h1;
      d.h2 = h2;
      d.h3 = h3;
      d.h4 = h4;
      d.len = len;
      allow.remaining -= take;
      allow.used += take;
      this.bodyDecoded += take;
      this.bodyEscaped += take;
      this.bytePos += take;
      return take < n ? -1 : end;
    }
    if (this.strMode === StrMode.MatchExact) {
      if (this.strTargetMatch) {
        if (this.strTargetPos + n > this.strTarget.length) {
          this.strTargetMatch = false;
        } else {
          for (let k = 0; k < n; k += 1) {
            if (piece.charCodeAt(start + k) !== this.strTarget.charCodeAt(this.strTargetPos + k)) {
              this.strTargetMatch = false;
              break;
            }
          }
          if (this.strTargetMatch) this.strTargetPos += n;
        }
      }
      this.bytePos += n;
      return end;
    }
    if (!this.strOverflow) {
      if (this.strBufBytes + n <= this.strBufCap) {
        if (!this.ensureRoomForFixed(n)) return -1;
        this.strBuf += piece.slice(start, end);
        this.strBufBytes += n;
      } else {
        this.strOverflow = true;
        this.strBuf = "";
        this.strBufBytes = 0;
      }
    }
    this.bytePos += n;
    return end;
  }

  hasContent(): boolean {
    return this.bytePos > this.lineStartByte || this.failed;
  }

  currentBytePos(): number {
    return this.bytePos;
  }

  advanceBytePos(delta: number): void {
    this.bytePos += delta;
  }

  finish(lineNo: number): ScannedLine | undefined | null {
    if (this.failed || this.inStr || this.strPendingRawHi >= 0) return null;
    if (this.inNum) {
      if (!this.finishNumber()) return null;
    }
    if (this.litTarget.length > 0 || !this.rootDone || this.stack.length !== 0) return null;
    if (this.sessionBad || this.cwdBad) return null;
    if (this.topType !== "user" && this.topType !== "assistant") return undefined;
    const role = this.topType;
    const msg = this.msg;
    if (!msg || !msg.isObj || !msg.roleValid || msg.role !== role) return null;
    const primary = role === "assistant" ? msg.id : undefined;
    if (this.hiddenMask !== 0 || msg.model === "<synthetic>") return undefined;
    if ((role === "assistant" && !msg.idValid) || this.uuidInvalid || this.apiBlockInvalid)
      return null;
    if ((msg.contentKind !== 1 && msg.contentKind !== 2) || msg.blockInvalid || msg.blockOverflow)
      return null;
    const base = this.apiBlockIndex ?? 0;
    const blocks = msg.blocks;
    msg.blocks = [];
    if (base !== 0) {
      for (let i = 0; i < blocks.length; i += 1) {
        const b = blocks[i];
        if (b)
          blocks[i] =
            b[3] !== undefined ? [base + b[0], b[1], b[2], b[3]] : [base + b[0], b[1], b[2]];
      }
    }
    if (blocks.length > 0 && this.uuid === undefined && primary === undefined) return null;
    return {
      line: lineNo,
      role,
      uuid: this.uuid,
      uuidPos: this.uuidPos,
      primary,
      primaryPos: role === "assistant" ? msg.idPos : 0,
      indexed: this.apiBlockIndex !== undefined,
      blocks,
    };
  }

  private stepCodeUnit(code: number, allow: HashAllowance): boolean {
    if (this.inStr) return this.stepString(code, allow);
    if (code >= 0xd800 && code <= 0xdfff) return false;
    if (this.litTarget.length > 0) {
      this.bytePos += code < 0x80 ? 1 : code < 0x800 ? 2 : 3;
      if (code !== this.litTarget.charCodeAt(this.litPos)) return false;
      this.litPos += 1;
      if (this.litPos === this.litTarget.length) {
        const lit = this.litTarget;
        this.litTarget = "";
        this.litPos = 0;
        this.onPrimitive(lit);
      }
      return true;
    }
    if (this.inNum) {
      if (this.tryNumChar(code)) {
        this.bytePos += 1;
        return true;
      }
      if (!this.finishNumber()) return false;
    }
    if (isWs(code)) {
      this.bytePos += 1;
      return true;
    }
    if (this.rootDone) return false;
    if (!this.started) {
      if (code !== 0x7b) return false;
      if (!this.ensureRoomForFixed(32)) return false;
      this.started = true;
      this.bytePos += 1;
      this.stack.push({ kind: CtxKind.ObjKeyOrEnd, path: RolePath.Root, key: "", arrIdx: 0 });
      return true;
    }
    return this.stepStructural(code);
  }

  private stepStructural(code: number): boolean {
    if (this.afterComma && (code === 0x7d || code === 0x5d)) return false;
    this.afterComma = code === 0x2c;
    const top = this.stack[this.stack.length - 1];
    if (!top) return false;
    if (top.kind === CtxKind.ObjKeyOrEnd) {
      if (code === 0x7d) return this.closeContainer(0x7d);
      if (code !== 0x22) return false;
      this.startString(StrMode.Key, 256, "");
      this.bytePos += 1;
      return true;
    }
    if (top.kind === CtxKind.ObjColon) {
      if (code !== 0x3a) return false;
      top.kind = CtxKind.ObjVal;
      this.bytePos += 1;
      return true;
    }
    if (top.kind === CtxKind.ObjCommaOrEnd) {
      if (code === 0x7d) return this.closeContainer(0x7d);
      if (code !== 0x2c) return false;
      top.kind = CtxKind.ObjKeyOrEnd;
      this.bytePos += 1;
      return true;
    }
    if (top.kind === CtxKind.ArrValOrEnd) {
      if (code === 0x5d) return this.closeContainer(0x5d);
      return this.startValue(code, top);
    }
    if (top.kind === CtxKind.ArrCommaOrEnd) {
      if (code === 0x5d) return this.closeContainer(0x5d);
      if (code !== 0x2c) return false;
      top.arrIdx += 1;
      top.kind = CtxKind.ArrValOrEnd;
      this.bytePos += 1;
      return true;
    }
    return this.startValue(code, top);
  }

  private startValue(code: number, top: Frame): boolean {
    if (code === 0x7b) {
      const nextPath = this.childObjPath(top);
      if (nextPath === undefined) return false;
      this.advanceParentAfterStart(top);
      this.bytePos += 1;
      return this.enterContainer(top, CtxKind.ObjKeyOrEnd, nextPath);
    }
    if (code === 0x5b) {
      const nextPath = this.childArrPath(top);
      this.advanceParentAfterStart(top);
      this.bytePos += 1;
      return this.enterContainer(top, CtxKind.ArrValOrEnd, nextPath);
    }
    if (code === 0x22) {
      this.beginValueString(top);
      this.bytePos += 1;
      return true;
    }
    if (code === 0x74) {
      this.litTarget = "true";
      this.litPos = 1;
      this.bytePos += 1;
      return true;
    }
    if (code === 0x66) {
      this.litTarget = "false";
      this.litPos = 1;
      this.bytePos += 1;
      return true;
    }
    if (code === 0x6e) {
      this.litTarget = "null";
      this.litPos = 1;
      this.bytePos += 1;
      return true;
    }
    if (code === 0x2d || isDigit(code)) {
      this.inNum = true;
      this.indexNumber =
        top.path === RolePath.Root && top.key === "apiBlockIndex"
          ? new IndexNumber(code)
          : undefined;
      this.numState = code === 0x2d ? 1 : code === 0x30 ? 2 : 3;
      this.bytePos += 1;
      return true;
    }
    return false;
  }

  private childObjPath(top: Frame): RolePath | undefined {
    if (top.path === RolePath.Root && top.key === "message") {
      if (!this.ensureRoomForFixed(32)) return undefined;
      this.msg = freshMsg();
      return RolePath.Message;
    }
    if (top.path === RolePath.ContentArr) {
      if (!this.ensureRoomForFixed(80)) return undefined;
      this.curBlock = freshBlock();
      return RolePath.ContentBlock;
    }
    this.markNonPrimitiveField(top, 3);
    return RolePath.Other;
  }

  private childArrPath(top: Frame): RolePath {
    if (top.path === RolePath.Message && top.key === "content" && this.msg) {
      this.msg.contentKind = 2;
      this.msg.blocks = [];
      this.msg.blockInvalid = false;
      this.msg.blockOverflow = false;
      return RolePath.ContentArr;
    }
    this.markNonPrimitiveField(top, 3);
    return RolePath.Other;
  }

  private markNonPrimitiveField(top: Frame, kind: number): void {
    if (top.path === RolePath.Root) {
      if (top.key === "sessionId") this.sessionBad = true;
      else if (top.key === "cwd") this.cwdBad = true;
      else if (top.key === "type") this.topType = undefined;
      else if (top.key === "uuid") this.uuidInvalid = true;
      else if (top.key === "apiBlockIndex") this.apiBlockInvalid = true;
      else if (top.key === "message") {
        this.msg = freshMsg();
        this.msg.isObj = false;
      } else {
        const hb = hiddenBit(top.key);
        if (hb !== 0) this.hiddenMask &= ~hb;
      }
    } else if (top.path === RolePath.Message && this.msg) {
      if (top.key === "role") this.msg.roleValid = false;
      else if (top.key === "id") this.msg.idValid = false;
      else if (top.key === "model") this.msg.model = undefined;
      else if (top.key === "content") this.msg.contentKind = kind === 3 ? 3 : 0;
    } else if (top.path === RolePath.ContentBlock && this.curBlock) {
      if (top.key === "type") {
        this.curBlock.hasType = true;
        this.curBlock.typeIsText = false;
      } else if (top.key === "text") {
        this.curBlock.hasText = true;
        this.curBlock.textValid = false;
      }
    }
  }

  private advanceParentAfterStart(top: Frame): void {
    if (top.kind === CtxKind.ObjVal) top.kind = CtxKind.ObjCommaOrEnd;
    else if (top.kind === CtxKind.ArrValOrEnd) top.kind = CtxKind.ArrCommaOrEnd;
  }

  private enterContainer(top: Frame, kind: CtxKind, path: RolePath): boolean {
    if (top.path === RolePath.Other) {
      const extra = this.ignored.nextPushExtraBytes();
      if (extra > 0 && !this.ensureRoomForFixed(extra)) return false;
      this.ignored.push(top.kind === CtxKind.ObjCommaOrEnd);
      top.kind = kind;
      top.arrIdx = 0;
      top.key = "";
      return true;
    }
    if (!this.ensureRoomForFixed(32)) return false;
    this.stack.push({ kind, path, key: "", arrIdx: 0 });
    return true;
  }

  private closeContainer(ch: number): boolean {
    const parentObject = this.ignored.pop();
    if (parentObject !== undefined) {
      const current = this.stack[this.stack.length - 1];
      if (!current) return false;
      current.kind = parentObject ? CtxKind.ObjCommaOrEnd : CtxKind.ArrCommaOrEnd;
      this.bytePos += 1;
      return true;
    }
    const popped = this.stack.pop();
    if (!popped) return false;
    this.bytePos += 1;
    if (popped.path === RolePath.ContentBlock && this.curBlock && this.msg) {
      const b = this.curBlock;
      this.curBlock = undefined;
      if (b.hasType && b.typeIsText) {
        if (!b.hasText || !b.textValid || b.digest === undefined) {
          this.msg.blockInvalid = true;
        } else if (b.decodedBytes > 0) {
          const parent = this.stack[this.stack.length - 1];
          const relIdx = parent ? parent.arrIdx : 0;
          if (
            !this.pushScannedBlock([
              relIdx,
              "",
              b.decodedBytes,
              {
                rawStart: b.rawStart,
                rawLen: b.rawLen,
                escapedBytes: b.escapedBytes,
                digest: b.digest,
              },
            ])
          ) {
            return false;
          }
        }
      }
    }
    if (this.stack.length === 0) {
      if (ch !== 0x7d) return false;
      this.rootDone = true;
    }
    return true;
  }

  private beginValueString(top: Frame): void {
    if (top.path === RolePath.Root) {
      const hb = hiddenBit(top.key);
      if (hb !== 0) this.hiddenMask &= ~hb;
      if (top.key === "sessionId") return this.startString(StrMode.MatchExact, 0, this.session);
      if (top.key === "cwd") return this.startString(StrMode.MatchExact, 0, this.cwd);
      if (top.key === "type") return this.startString(StrMode.SmallVal, 32, "");
      if (top.key === "uuid") return this.startString(StrMode.SmallVal, MAX_KEY_BYTES, "");
      if (top.key === "apiBlockIndex") this.apiBlockInvalid = true;
      else if (top.key === "message") {
        this.msg = freshMsg();
        this.msg.isObj = false;
      }
      return this.startString(StrMode.Skip, 0, "");
    }
    if (top.path === RolePath.Message && this.msg) {
      if (top.key === "role" || top.key === "model")
        return this.startString(StrMode.SmallVal, 64, "");
      if (top.key === "id") return this.startString(StrMode.SmallVal, MAX_KEY_BYTES, "");
      if (top.key === "content") {
        this.msg.contentKind = 1;
        this.msg.blocks = [];
        this.msg.blockInvalid = false;
        this.msg.blockOverflow = false;
        return this.startString(StrMode.Body, 0, "");
      }
      return this.startString(StrMode.Skip, 0, "");
    }
    if (top.path === RolePath.ContentBlock && this.curBlock) {
      if (top.key === "type") return this.startString(StrMode.SmallVal, 32, "");
      if (top.key === "text") return this.startString(StrMode.Body, 0, "");
    }
    this.startString(StrMode.Skip, 0, "");
  }

  private startString(mode: StrMode, cap: number, target: string): void {
    this.inStr = true;
    this.strMode = mode;
    this.strStartByte = this.bytePos;
    this.strEsc = false;
    this.strHexNeed = 0;
    this.strHexVal = 0;
    this.strHighSurr = -1;
    this.strLoneSurrogate = false;
    this.strPendingRawHi = -1;
    this.strBuf = "";
    this.strBufBytes = 0;
    this.strBufCap = cap;
    this.strOverflow = false;
    this.strTarget = target;
    this.strTargetPos = 0;
    this.strTargetMatch = true;
    if (mode === StrMode.Body) {
      this.bodyDigest = newDigest();
      this.bodyDecoded = 0;
      this.bodyEscaped = 2;
    }
  }

  private stepString(code: number, allow: HashAllowance): boolean {
    if (this.strPendingRawHi >= 0) {
      if (code < 0xdc00 || code > 0xdfff) return false;
      const hi = this.strPendingRawHi;
      this.strPendingRawHi = -1;
      this.bytePos += 4;
      const cp = 0x10000 + ((hi - 0xd800) << 10) + (code - 0xdc00);
      return this.emitDecodedCp(cp, allow);
    }
    if (this.strHexNeed > 0) {
      const hv = hexVal(code);
      if (hv < 0) return false;
      this.bytePos += 1;
      this.strHexVal = (this.strHexVal << 4) | hv;
      this.strHexNeed -= 1;
      if (this.strHexNeed > 0) return true;
      const u = this.strHexVal;
      if (this.strHighSurr >= 0) {
        if (u >= 0xdc00 && u <= 0xdfff) {
          const cp = 0x10000 + ((this.strHighSurr - 0xd800) << 10) + (u - 0xdc00);
          this.strHighSurr = -1;
          return this.emitDecodedCp(cp, allow);
        }
        this.strLoneSurrogate = true;
        this.strHighSurr = -1;
      }
      if (u >= 0xd800 && u <= 0xdbff) {
        if (this.strMode !== StrMode.Skip) this.strHighSurr = u;
        return true;
      }
      if (u >= 0xdc00 && u <= 0xdfff) {
        if (this.strMode !== StrMode.Skip) this.strLoneSurrogate = true;
        return true;
      }
      return this.emitDecodedCp(u, allow);
    }
    if (this.strEsc) {
      this.strEsc = false;
      this.bytePos += 1;
      if (code === 0x75) {
        this.strHexNeed = 4;
        this.strHexVal = 0;
        return true;
      }
      if (this.strHighSurr >= 0) {
        this.strLoneSurrogate = true;
        this.strHighSurr = -1;
      }
      const mapped = mappedEscape(code);
      if (mapped < 0) return false;
      return this.emitDecodedCp(mapped, allow);
    }
    if (code === 0x5c) {
      this.bytePos += 1;
      this.strEsc = true;
      return true;
    }
    if (this.strHighSurr >= 0) {
      this.strLoneSurrogate = true;
      this.strHighSurr = -1;
    }
    if (code === 0x22) {
      this.bytePos += 1;
      this.inStr = false;
      return this.finishString();
    }
    if (code < 0x20) return false;
    if (code >= 0xd800 && code <= 0xdbff) {
      this.strPendingRawHi = code;
      return true;
    }
    if (code >= 0xdc00 && code <= 0xdfff) return false;
    this.bytePos += code < 0x80 ? 1 : code < 0x800 ? 2 : 3;
    return this.emitDecodedCp(code, allow);
  }

  private emitDecodedCp(cp: number, allow: HashAllowance): boolean {
    if (this.strMode === StrMode.Skip) return true;
    if (this.strMode === StrMode.Body) {
      const added = feedCodePoint(this.bodyDigest, cp, allow);
      if (added === undefined) return false;
      this.bodyDecoded += added;
      this.bodyEscaped += escapedLenForCp(cp);
      return true;
    }
    if (this.strMode === StrMode.MatchExact) {
      if (!this.strTargetMatch) return true;
      const chunk = String.fromCodePoint(cp);
      if (
        this.strTargetPos + chunk.length > this.strTarget.length ||
        !this.strTarget.startsWith(chunk, this.strTargetPos)
      ) {
        this.strTargetMatch = false;
      } else {
        this.strTargetPos += chunk.length;
      }
      return true;
    }
    if (!this.strOverflow) {
      const ch = String.fromCodePoint(cp);
      const add = utf8ByteLen(ch);
      const nextBytes = this.strBufBytes + add;
      if (nextBytes <= this.strBufCap) {
        if (!this.ensureRoomForFixed(add)) return false;
        this.strBufBytes = nextBytes;
        this.strBuf += ch;
      } else {
        this.strOverflow = true;
        this.strBuf = "";
        this.strBufBytes = 0;
      }
    }
    return true;
  }

  private finishString(): boolean {
    const top = this.stack[this.stack.length - 1];
    if (!top) return false;
    const bad = this.strOverflow || this.strLoneSurrogate;
    const buf = this.strBuf;
    this.strBuf = "";
    this.strBufBytes = 0;
    if (this.strMode === StrMode.Key) {
      top.key = bad ? "" : buf;
      top.kind = CtxKind.ObjColon;
      return true;
    }
    this.advanceParentAfterStart(top);
    const rawStart = this.strStartByte;
    const rawLen = this.bytePos - rawStart;
    if (top.path === RolePath.Root) {
      if (top.key === "sessionId") {
        this.sessionBad =
          this.strLoneSurrogate ||
          !(this.strTargetMatch && this.strTargetPos === this.strTarget.length);
      } else if (top.key === "cwd") {
        this.cwdBad =
          this.strLoneSurrogate ||
          !(this.strTargetMatch && this.strTargetPos === this.strTarget.length);
      } else if (top.key === "type") {
        this.topType = bad ? undefined : buf;
      } else if (top.key === "uuid") {
        if (bad) this.uuidInvalid = true;
        else {
          this.uuidInvalid = false;
          this.uuid = buf.trim() ? buf : undefined;
          this.uuidPos = rawStart;
        }
      }
      return true;
    }
    if (top.path === RolePath.Message && this.msg) {
      if (top.key === "role") {
        this.msg.roleValid = !bad;
        this.msg.role = bad ? undefined : buf;
      } else if (top.key === "id") {
        if (bad) this.msg.idValid = false;
        else {
          this.msg.idValid = true;
          this.msg.id = buf.trim() ? buf : undefined;
          this.msg.idPos = rawStart;
        }
      } else if (top.key === "model") {
        this.msg.model = bad ? undefined : buf;
      } else if (top.key === "content" && this.strMode === StrMode.Body) {
        if (this.strLoneSurrogate) {
          this.msg.blockInvalid = true;
        } else if (this.bodyDecoded > 0) {
          if (
            !this.pushScannedBlock([
              0,
              "",
              this.bodyDecoded,
              {
                rawStart,
                rawLen,
                escapedBytes: this.bodyEscaped,
                digest: finishDigestWords(this.bodyDigest),
              },
            ])
          ) {
            return false;
          }
        }
      }
      return true;
    }
    if (top.path === RolePath.ContentBlock && this.curBlock) {
      if (top.key === "type") {
        this.curBlock.hasType = true;
        this.curBlock.typeIsText = !bad && buf === "text";
      } else if (top.key === "text" && this.strMode === StrMode.Body) {
        this.curBlock.hasText = true;
        this.curBlock.textValid = !this.strLoneSurrogate;
        this.curBlock.rawStart = rawStart;
        this.curBlock.rawLen = rawLen;
        this.curBlock.decodedBytes = this.bodyDecoded;
        this.curBlock.escapedBytes = this.bodyEscaped;
        this.curBlock.digest = finishDigestWords(this.bodyDigest);
      }
    }
    return true;
  }

  private tryNumChar(code: number): boolean {
    const s = this.numState;
    if (s === 1) {
      if (code === 0x30) {
        this.numState = 2;
        this.appendNum(code);
        return true;
      }
      if (code >= 0x31 && code <= 0x39) {
        this.numState = 3;
        this.appendNum(code);
        return true;
      }
      return false;
    }
    if (s === 3 && isDigit(code)) {
      this.appendNum(code);
      return true;
    }
    if ((s === 2 || s === 3) && code === 0x2e) {
      this.numState = 4;
      this.appendNum(code);
      return true;
    }
    if (s === 4 && isDigit(code)) {
      this.numState = 5;
      this.appendNum(code);
      return true;
    }
    if (s === 5 && isDigit(code)) {
      this.appendNum(code);
      return true;
    }
    if ((s === 2 || s === 3 || s === 5) && (code === 0x65 || code === 0x45)) {
      this.numState = 6;
      this.appendNum(code);
      return true;
    }
    if (s === 6 && (code === 0x2b || code === 0x2d)) {
      this.numState = 7;
      this.appendNum(code);
      return true;
    }
    if ((s === 6 || s === 7 || s === 8) && isDigit(code)) {
      this.numState = 8;
      this.appendNum(code);
      return true;
    }
    return false;
  }

  private appendNum(code: number): void {
    this.indexNumber?.append(code, this.numState);
  }

  private finishNumber(): boolean {
    const valid =
      this.numState === 2 || this.numState === 3 || this.numState === 5 || this.numState === 8;
    this.inNum = false;
    const number = this.indexNumber;
    this.indexNumber = undefined;
    this.numState = 0;
    if (!valid) return false;
    const top = this.stack[this.stack.length - 1];
    if (!top) return false;
    this.advanceParentAfterStart(top);
    if (top.path === RolePath.Root && top.key === "apiBlockIndex") {
      if (!number) return false;
      const n = number.value();
      if (Number.isSafeInteger(n) && n >= 0) {
        this.apiBlockInvalid = false;
        this.apiBlockIndex = n;
      } else {
        this.apiBlockInvalid = true;
      }
      return true;
    }
    this.markNonPrimitiveField(top, 3);
    return true;
  }

  private onPrimitive(lit: string): void {
    const top = this.stack[this.stack.length - 1];
    if (!top) return;
    this.advanceParentAfterStart(top);
    if (top.path === RolePath.Root) {
      const hb = hiddenBit(top.key);
      if (hb !== 0) {
        if (lit === "true") this.hiddenMask |= hb;
        else this.hiddenMask &= ~hb;
        return;
      }
    }
    this.markNonPrimitiveField(top, 3);
  }
}

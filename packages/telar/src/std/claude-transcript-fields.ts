import {
  type DigestState,
  type DigestWords,
  type HashAllowance,
  type StagedBlock,
  updateDigestUnit,
} from "./claude-transcript-stage.js";

export const isWs = (c: number): boolean => c === 0x20 || c === 0x09 || c === 0x0d || c === 0x0a;
export const isDigit = (c: number): boolean => c >= 0x30 && c <= 0x39;
export const hexVal = (c: number): number => {
  if (c >= 0x30 && c <= 0x39) return c - 0x30;
  if (c >= 0x61 && c <= 0x66) return c - 0x61 + 10;
  if (c >= 0x41 && c <= 0x46) return c - 0x41 + 10;
  return -1;
};

export const hiddenBit = (k: string): number => {
  if (k === "isSidechain") return 1;
  if (k === "isMeta") return 2;
  if (k === "isCompactSummary") return 4;
  if (k === "isVisibleInTranscriptOnly") return 8;
  return 0;
};

export const mappedEscape = (code: number): number => {
  if (code === 0x22) return 0x22;
  if (code === 0x5c) return 0x5c;
  if (code === 0x2f) return 0x2f;
  if (code === 0x62) return 0x08;
  if (code === 0x66) return 0x0c;
  if (code === 0x6e) return 0x0a;
  if (code === 0x72) return 0x0d;
  if (code === 0x74) return 0x09;
  return -1;
};

export const escapedLenForCp = (cp: number): number => {
  if (cp === 0x08 || cp === 0x09 || cp === 0x0a || cp === 0x0c || cp === 0x0d) return 2;
  if (cp === 0x22 || cp === 0x5c) return 2;
  if (cp < 0x20) return 6;
  if (cp < 0x80) return 1;
  if (cp < 0x800) return 2;
  if (cp < 0x10000) return 3;
  return 4;
};

export const feedCodePoint = (
  d: DigestState,
  cp: number,
  allow: HashAllowance,
): number | undefined => {
  const bytes = cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
  if (allow.remaining < bytes) return undefined;
  allow.remaining -= bytes;
  allow.used += bytes;
  if (cp < 0x10000) {
    updateDigestUnit(d, cp);
  } else {
    const off = cp - 0x10000;
    updateDigestUnit(d, 0xd800 + (off >> 10));
    updateDigestUnit(d, 0xdc00 + (off & 0x3ff));
  }
  return bytes;
};

export class IndexNumber {
  private digits = "";
  private scale = 0;
  private exponent = 0;
  private negativeExponent = false;
  private discardedNonzero = false;
  private readonly sign: string;

  constructor(first: number) {
    this.sign = first === 0x2d ? "-" : "";
    if (first > 0x30) this.digits = String.fromCharCode(first);
  }

  append(code: number, state: number): void {
    if (state === 7) this.negativeExponent = code === 0x2d;
    if (!isDigit(code)) return;
    if (state === 8) {
      this.exponent = Math.min(10_000_000, this.exponent * 10 + (code - 0x30));
      return;
    }
    if (state === 5) this.scale -= 1;
    if (code === 0x30 && this.digits === "") return;
    if (this.digits.length < 800) this.digits += String.fromCharCode(code);
    else {
      this.scale += 1;
      if (code !== 0x30) this.discardedNonzero = true;
    }
  }

  value(): number {
    if (!this.digits) return 0;
    const power = this.scale + (this.negativeExponent ? -this.exponent : this.exponent);
    const tail = this.discardedNonzero ? "1" : "";
    return Number(this.sign + this.digits + tail + "e" + (power - tail.length));
  }
}

export class IgnoredParents {
  private pages: Uint8Array[] = [];
  private depth = 0;

  nextPushExtraBytes(): number {
    return this.pages[this.depth >> 13] === undefined ? 1024 : 0;
  }

  retainedBytes(): number {
    return this.pages.length * 1024;
  }

  push(object: boolean): void {
    const index = this.depth >> 13;
    const page = (this.pages[index] ??= new Uint8Array(1024));
    const offset = (this.depth >> 3) & 1023;
    const mask = 1 << (this.depth & 7);
    const prev = page[offset] ?? 0;
    page[offset] = object ? prev | mask : prev & ~mask;
    this.depth += 1;
  }

  pop(): boolean | undefined {
    if (this.depth === 0) return undefined;
    this.depth -= 1;
    const byte = this.pages[this.depth >> 13]?.[(this.depth >> 3) & 1023] ?? 0;
    return (byte & (1 << (this.depth & 7))) !== 0;
  }
}

export const CtxKind = {
  ObjKeyOrEnd: 1,
  ObjColon: 2,
  ObjVal: 3,
  ObjCommaOrEnd: 4,
  ArrValOrEnd: 5,
  ArrCommaOrEnd: 6,
} as const;
export type CtxKind = (typeof CtxKind)[keyof typeof CtxKind];

export const StrMode = {
  Skip: 0,
  Key: 1,
  SmallVal: 2,
  MatchExact: 3,
  Body: 4,
} as const;
export type StrMode = (typeof StrMode)[keyof typeof StrMode];

export const RolePath = {
  Root: 0,
  Message: 1,
  ContentArr: 2,
  ContentBlock: 3,
  Other: 4,
} as const;
export type RolePath = (typeof RolePath)[keyof typeof RolePath];

export interface Frame {
  kind: CtxKind;
  path: RolePath;
  key: string;
  arrIdx: number;
}

export interface PendingBlock {
  hasType: boolean;
  typeIsText: boolean;
  hasText: boolean;
  textValid: boolean;
  rawStart: number;
  rawLen: number;
  decodedBytes: number;
  escapedBytes: number;
  digest: DigestWords | undefined;
}

export interface PendingMsg {
  isObj: boolean;
  role: string | undefined;
  roleValid: boolean;
  id: string | undefined;
  idPos: number;
  idValid: boolean;
  model: string | undefined;
  contentKind: 0 | 1 | 2 | 3;
  blocks: (StagedBlock | undefined)[];
  blockInvalid: boolean;
  blockOverflow: boolean;
}

export const freshMsg = (): PendingMsg => ({
  isObj: true,
  role: undefined,
  roleValid: true,
  id: undefined,
  idPos: 0,
  idValid: true,
  model: undefined,
  contentKind: 0,
  blocks: [],
  blockInvalid: false,
  blockOverflow: false,
});

export const freshBlock = (): PendingBlock => ({
  hasType: false,
  typeIsText: false,
  hasText: false,
  textValid: true,
  rawStart: 0,
  rawLen: 0,
  decodedBytes: 0,
  escapedBytes: 0,
  digest: undefined,
});

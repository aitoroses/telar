export const ERRORS: ReadonlySet<string> = new Set([
  "INVALID_FRAME",
  "UNSUPPORTED_VERSION",
  "WRONG_DIRECTION",
  "STALE_BINDING",
  "CAPABILITY_UNAVAILABLE",
  "CONFLICT",
  "REFUSED",
]);

export const PENDING_STATES: ReadonlySet<string> = new Set([
  "pending",
  "executing",
  "refused",
  "indeterminate",
]);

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

export const HEAD_MASK: number =
  (ROOT_BIT["format"] ?? 0) |
  (ROOT_BIT["kind"] ?? 0) |
  (ROOT_BIT["instance"] ?? 0) |
  (ROOT_BIT["surface"] ?? 0) |
  (ROOT_BIT["seat"] ?? 0) |
  (ROOT_BIT["generation"] ?? 0);

export const bitOf = (k: string): number => ROOT_BIT[k] ?? 0;

export const maskOf = (...ks: readonly string[]): number => {
  let m = 0;
  for (const k of ks) m |= bitOf(k);
  return m;
};

export type KindDirs = {
  readonly host: boolean;
  readonly client: boolean;
};

export const KIND_DIRS: Readonly<Record<string, KindDirs>> = {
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

export const isJsonWs = (c: number): boolean => c === 0x20 || c === 0x09;

export const isJsTrimWs = (c: number): boolean =>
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

export const hexVal = (c: number): number => {
  if (c >= 0x30 && c <= 0x39) return c - 0x30;
  if (c >= 0x61 && c <= 0x66) return c - 0x61 + 10;
  if (c >= 0x41 && c <= 0x46) return c - 0x41 + 10;
  return -1;
};

export const mappedEsc = (c: number): number => {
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

export const StrKind = {
  Key: 0,
  Skip: 1,
  Format: 2,
  Small: 3,
  Binding: 4,
  Id: 5,
  Text: 6,
  ItemId: 7,
} as const;
export type StrKind = (typeof StrKind)[keyof typeof StrKind];

export const CtxKind = {
  ObjKeyOrEnd: 1,
  ObjKeyOnly: 2,
  ObjColon: 3,
  ObjVal: 4,
  ObjCommaOrEnd: 5,
  ArrValOrEnd: 6,
  ArrValOnly: 7,
  ArrCommaOrEnd: 8,
} as const;
export type CtxKind = (typeof CtxKind)[keyof typeof CtxKind];

export const PathKind = {
  Root: 0,
  Cursor: 1,
  Item: 2,
  ItemsArr: 3,
  QuestionsArr: 4,
  Question: 5,
  Other: 6,
} as const;
export type PathKind = (typeof PathKind)[keyof typeof PathKind];

export interface FrameCtx {
  kind: CtxKind;
  path: PathKind;
  key: string;
  keys: Set<string> | undefined;
}

export interface CursorAccum {
  valid: boolean;
  hasEpoch: boolean;
  hasOffset: boolean;
  extra: boolean;
}

export interface ItemAccum {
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

export interface QuestionAccum {
  valid: boolean;
  hasId: boolean;
  hasQuestion: boolean;
  extra: boolean;
}

export const freshCursor = (): CursorAccum => ({
  valid: true,
  hasEpoch: false,
  hasOffset: false,
  extra: false,
});

export const freshItem = (): ItemAccum => ({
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

export const freshQuestion = (): QuestionAccum => ({
  valid: true,
  hasId: false,
  hasQuestion: false,
  extra: false,
});

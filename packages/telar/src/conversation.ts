export const CONVERSATION_FORMAT = "telar.conversation/1";
const MAX_FRAME_BYTES = 1_048_576;

export interface ConversationBinding {
  readonly instance: string;
  readonly surface: string;
  readonly seat: string;
  readonly generation: string;
}
export interface ConversationCursor {
  readonly epoch: string;
  readonly offset: number;
}
export interface ConversationItem {
  readonly id: string;
  readonly order: number;
  readonly revision: number;
  readonly role: "user" | "assistant";
  readonly text: string;
}
export type ConversationDirection = "host-to-client" | "client-to-host";
export type ConversationErrorCode =
  | "INVALID_FRAME"
  | "UNSUPPORTED_VERSION"
  | "WRONG_DIRECTION"
  | "STALE_BINDING"
  | "CAPABILITY_UNAVAILABLE"
  | "CONFLICT"
  | "REFUSED";
type Head<K extends string> = ConversationBinding & {
  readonly format: typeof CONVERSATION_FORMAT;
  readonly kind: K;
};
type Req = { readonly requestId: string };
type Cur = { readonly cursor: ConversationCursor };
type Pending = "pending" | "executing" | "refused" | "indeterminate";
export type ConversationFrame =
  | (Head<"focus"> & Req)
  | (Head<"snapshot"> &
      Req &
      Cur & { readonly items: readonly ConversationItem[]; readonly complete: boolean })
  | (Head<"upsert"> & Cur & { readonly item: ConversationItem })
  | (Head<"activity"> &
      ({ readonly state: "idle" } | { readonly state: "running"; readonly attemptId: string }))
  | (Head<"status"> &
      Req &
      ({ readonly state: Pending } | { readonly state: "settled"; readonly workId: string }))
  | (Head<"inbox"> & {
      readonly questions: readonly { readonly id: string; readonly question: string }[];
    })
  | (Head<"error"> & { readonly code: ConversationErrorCode; readonly requestId?: string })
  | (Head<"register"> & Req & { readonly cursor?: ConversationCursor })
  | (Head<"ack"> & Req & Cur)
  | (Head<"submit"> & Req & { readonly text: string })
  | (Head<"interrupt"> & Req & { readonly attemptId: string })
  | (Head<"request-status"> & Req)
  | (Head<"reply"> & Req & { readonly askId: string; readonly text: string });
export type ConversationDecoded =
  | { readonly ok: true; readonly frame: ConversationFrame }
  | {
      readonly ok: false;
      readonly code: "INVALID_FRAME" | "UNSUPPORTED_VERSION" | "WRONG_DIRECTION" | "STALE_BINDING";
      readonly message: string;
    };

type Rec = Readonly<Record<string, unknown>>;
type Check = (v: unknown) => boolean;
type Shape = Readonly<Record<string, Check>>;
const isRec = (v: unknown): v is Rec => typeof v === "object" && v !== null && !Array.isArray(v);
const id: Check = (v) => typeof v === "string" && v.trim().length > 0;
const text: Check = (v) => typeof v === "string";
const count: Check = (v) => typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const oneOf =
  (...vs: readonly string[]): Check =>
  (v) =>
    typeof v === "string" && vs.includes(v);
const fits = (o: Rec, req: Shape, opt: Shape = {}): boolean =>
  Object.keys(o).every((k) => Object.hasOwn(req, k) || Object.hasOwn(opt, k)) &&
  Object.entries(req).every(([k, c]) => Object.hasOwn(o, k) && c(o[k])) &&
  Object.entries(opt).every(([k, c]) => !Object.hasOwn(o, k) || c(o[k]));
const shape =
  (req: Shape, opt?: Shape): Check =>
  (v) =>
    isRec(v) && fits(v, req, opt);
const cursor = shape({ epoch: id, offset: count });
const item = shape({ id, order: count, revision: count, role: oneOf("user", "assistant"), text });
const ordered = (v: unknown): v is readonly ConversationItem[] => {
  if (!Array.isArray(v) || !v.every(item)) return false;
  const xs: readonly Rec[] = v;
  const rising = xs.every((x, i) => i === 0 || Number(xs[i - 1]?.["order"]) < Number(x["order"]));
  return rising && new Set(xs.map((x) => x["id"])).size === xs.length;
};
const question = shape({ id, question: text });
const bindingShape: Shape = { instance: id, surface: id, seat: id, generation: id };
const ERRORS = [
  "INVALID_FRAME",
  "UNSUPPORTED_VERSION",
  "WRONG_DIRECTION",
  "STALE_BINDING",
  "CAPABILITY_UNAVAILABLE",
  "CONFLICT",
  "REFUSED",
] as const;
const H: ConversationDirection = "host-to-client";
const C: ConversationDirection = "client-to-host";
const KINDS: Readonly<Record<string, readonly [ConversationDirection, ...[Shape, Shape?][]]>> = {
  focus: [H, [{ requestId: id }]],
  snapshot: [
    H,
    [{ requestId: id, cursor, items: ordered, complete: (v) => typeof v === "boolean" }],
  ],
  upsert: [H, [{ cursor, item }]],
  activity: [H, [{ state: oneOf("idle") }], [{ state: oneOf("running"), attemptId: id }]],
  status: [
    H,
    [{ requestId: id, state: oneOf("pending", "executing", "refused", "indeterminate") }],
    [{ requestId: id, state: oneOf("settled"), workId: id }],
  ],
  inbox: [H, [{ questions: (v) => Array.isArray(v) && v.every(question) }]],
  error: [H, [{ code: oneOf(...ERRORS) }, { requestId: id }]],
  register: [C, [{ requestId: id }, { cursor }]],
  ack: [C, [{ requestId: id, cursor }]],
  submit: [C, [{ requestId: id, text: id }]],
  interrupt: [C, [{ requestId: id, attemptId: id }]],
  "request-status": [C, [{ requestId: id }]],
  reply: [C, [{ requestId: id, askId: id, text: id }]],
};

export const readConversationItems = (v: unknown): readonly ConversationItem[] | undefined =>
  ordered(v)
    ? Object.freeze(
        v.map(({ id: i, order, revision, role, text: t }) =>
          Object.freeze({ id: i, order, revision, role, text: t }),
        ),
      )
    : undefined;

export const readConversationBinding = (v: unknown): ConversationBinding | undefined =>
  isRec(v) && fits(v, bindingShape)
    ? Object.freeze({
        instance: String(v["instance"]),
        surface: String(v["surface"]),
        seat: String(v["seat"]),
        generation: String(v["generation"]),
      })
    : undefined;

const utf8Bytes = (s: string): number | undefined => {
  let n = 0;
  for (let i = 0; i < s.length; i += 1) {
    const c = s.charCodeAt(i);
    const hi = c >= 0xd800 && c <= 0xdbff;
    const lo = (j: number) => s.charCodeAt(j) >= 0xdc00 && s.charCodeAt(j) <= 0xdfff;
    if (hi && lo(i + 1)) i += 1;
    else if (hi || (c >= 0xdc00 && c <= 0xdfff)) return undefined;
    n += hi ? 4 : c < 0x80 ? 1 : c < 0x800 ? 2 : 3;
  }
  return n;
};

const head: Shape = { format: text, kind: text, ...bindingShape };
const isFrame = (raw: unknown, bodies: readonly [Shape, Shape?][]): raw is ConversationFrame =>
  isRec(raw) && bodies.some(([req, opt]) => fits(raw, { ...head, ...req }, opt));

const wellFormed = (v: unknown): boolean =>
  typeof v === "string"
    ? utf8Bytes(v) !== undefined
    : Array.isArray(v)
      ? v.every(wellFormed)
      : !isRec(v) || Object.entries(v).every(([k, x]) => wellFormed(k) && wellFormed(x));
const hasDuplicateKey = (line: string): boolean => {
  const open: Set<unknown>[] = [];
  for (const [t] of line.matchAll(/"(?:[^"\\]|\\.)*"\s*:?|[{}]/g)) {
    if (t === "{") open.push(new Set());
    else if (t === "}") open.pop();
    else if (t.endsWith(":")) {
      const key: unknown = JSON.parse(t.slice(0, -1).trimEnd());
      const keys = open.at(-1);
      if (keys?.has(key)) return true;
      keys?.add(key);
    }
  }
  return false;
};
const deepFreeze = <T>(v: T): T => {
  if (typeof v === "object" && v !== null) Object.values(v).forEach(deepFreeze);
  return Object.freeze(v);
};

const refuse = (code: Exclude<ConversationDecoded, { ok: true }>["code"], message: string) =>
  ({ ok: false, code, message }) as const;

export function decodeConversationFrame(
  line: string,
  expected: { readonly binding: ConversationBinding; readonly direction: ConversationDirection },
): ConversationDecoded {
  const bytes = typeof line === "string" ? utf8Bytes(line) : undefined;
  if (bytes === undefined) return refuse("INVALID_FRAME", "a frame is UTF-8 text");
  if (bytes === 0 || bytes > MAX_FRAME_BYTES)
    return refuse("INVALID_FRAME", "a frame holds 1 to 1048576 bytes");
  if (/[\r\n]/.test(line)) return refuse("INVALID_FRAME", "a frame is one line");
  let raw: unknown;
  try {
    raw = JSON.parse(line);
  } catch {
    return refuse("INVALID_FRAME", "a frame is one JSON object");
  }
  if (!isRec(raw) || hasDuplicateKey(line) || !wellFormed(raw))
    return refuse("INVALID_FRAME", "a frame is one JSON object of UTF-8 strings and distinct keys");
  const format = raw["format"];
  if (format !== CONVERSATION_FORMAT)
    return typeof format === "string" && /^telar\.conversation\/[0-9]+$/.test(format)
      ? refuse("UNSUPPORTED_VERSION", `only ${CONVERSATION_FORMAT} is supported`)
      : refuse("INVALID_FRAME", `format must be ${CONVERSATION_FORMAT}`);
  const kind = raw["kind"];
  const spec = typeof kind === "string" && Object.hasOwn(KINDS, kind) ? KINDS[kind] : undefined;
  if (!spec) return refuse("INVALID_FRAME", "kind is not a telar.conversation/1 kind");
  const [direction, ...bodies] = spec;
  if (direction !== expected.direction)
    return refuse("WRONG_DIRECTION", `${String(kind)} travels ${direction}`);
  if (!isFrame(raw, bodies)) return refuse("INVALID_FRAME", `${String(kind)} fields are invalid`);
  const want = readConversationBinding(expected.binding);
  const keys = ["instance", "surface", "seat", "generation"] as const;
  const same = want && keys.every((k) => raw[k] === want[k]);
  if (!same) return refuse("STALE_BINDING", "the frame is not for the current binding");
  return { ok: true, frame: deepFreeze(raw) };
}

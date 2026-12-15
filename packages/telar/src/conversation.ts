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
      (
        | { readonly state: "idle" | "held" }
        | { readonly state: "running"; readonly attemptId: string }
      ))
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
const NON_ASCII = /[\u0080-\uffff]/;
const utf8Bytes = (s: string): number | undefined => {
  if (!NON_ASCII.test(s)) return s.length;
  let n = 0;
  for (let i = 0; i < s.length; i += 1) {
    const c = s.charCodeAt(i);
    if (c < 0x80) {
      n += 1;
    } else if (c < 0x800) {
      n += 2;
    } else if (c >= 0xd800 && c <= 0xdbff) {
      const next = s.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        i += 1;
        n += 4;
      } else {
        return undefined;
      }
    } else if (c >= 0xdc00 && c <= 0xdfff) {
      return undefined;
    } else {
      n += 3;
    }
  }
  return n;
};
const text: Check = (v) => typeof v === "string" && utf8Bytes(v) !== undefined;
const id: Check = (v) => text(v) && String(v).trim().length > 0;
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
const orderOf = (x: unknown) => (isRec(x) ? Number(x["order"]) : Number.NaN);
const dense = (v: unknown): readonly unknown[] | undefined => {
  if (!Array.isArray(v)) return undefined;
  const out: unknown[] = [];
  for (let i = 0; i < v.length; i += 1) {
    if (!Object.hasOwn(v, i)) return undefined;
    const x: unknown = v[i];
    out.push(isRec(x) ? Object.fromEntries(Object.entries(x)) : x);
  }
  return out;
};
const orderedList = (xs: readonly unknown[]): xs is readonly ConversationItem[] =>
  xs.every(item) &&
  xs.every((x, i) => i === 0 || orderOf(xs[i - 1]) < orderOf(x)) &&
  new Set(xs.map((x) => isRec(x) && x["id"])).size === xs.length;
const ordered = (v: unknown): boolean => {
  const xs = dense(v);
  return xs !== undefined && orderedList(xs);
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
type Bodies = readonly [Shape, Shape?][];
type Ways = Partial<Record<ConversationDirection, Bodies>>;
const H = (...bodies: Bodies): Ways => ({ "host-to-client": bodies });
const C = (...bodies: Bodies): Ways => ({ "client-to-host": bodies });
const errorCode = oneOf(...ERRORS);
const KINDS: Readonly<Record<string, Ways>> = {
  focus: H([{ requestId: id }]),
  snapshot: H([{ requestId: id, cursor, items: ordered, complete: (v) => typeof v === "boolean" }]),
  upsert: H([{ cursor, item }]),
  activity: H([{ state: oneOf("idle", "held") }], [{ state: oneOf("running"), attemptId: id }]),
  status: H(
    [{ requestId: id, state: oneOf("pending", "executing", "refused", "indeterminate") }],
    [{ requestId: id, state: oneOf("settled"), workId: id }],
  ),
  inbox: H([{ questions: (v) => Array.isArray(v) && v.every(question) }]),
  error: {
    ...H([{ code: errorCode }, { requestId: id }]),
    ...C([{ code: errorCode, requestId: id }]),
  },
  register: C([{ requestId: id }, { cursor }]),
  ack: C([{ requestId: id, cursor }]),
  submit: C([{ requestId: id, text: id }]),
  interrupt: C([{ requestId: id, attemptId: id }]),
  "request-status": C([{ requestId: id }]),
  reply: C([{ requestId: id, askId: id, text: id }]),
};

const revOf = (x: unknown) => (isRec(x) ? Number(x["revision"]) : Number.NaN);
const orderedChanges = (xs: readonly unknown[]): xs is readonly ConversationItem[] =>
  xs.every(item) && xs.every((x, i) => i === 0 || revOf(xs[i - 1]) <= revOf(x));

export const readConversationItems = (v: unknown): readonly ConversationItem[] | undefined => {
  const copy = dense(v);
  return copy && orderedList(copy) ? Object.freeze(copy.map((x) => Object.freeze(x))) : undefined;
};

export const readConversationChanges = (v: unknown): readonly ConversationItem[] | undefined => {
  const copy = dense(v);
  return copy && orderedChanges(copy)
    ? Object.freeze(copy.map((x) => Object.freeze(x)))
    : undefined;
};

export const readConversationBinding = (v: unknown): ConversationBinding | undefined =>
  isRec(v) && fits(v, bindingShape)
    ? Object.freeze({
        instance: String(v["instance"]),
        surface: String(v["surface"]),
        seat: String(v["seat"]),
        generation: String(v["generation"]),
      })
    : undefined;

const head: Shape = { format: text, kind: text, ...bindingShape };
const isFrame = (raw: unknown, bodies: readonly [Shape, Shape?][]): raw is ConversationFrame =>
  isRec(raw) && bodies.some(([req, opt]) => fits(raw, { ...head, ...req }, opt));

const lexicallyAmbiguous = (line: string): boolean => {
  const open: Set<unknown>[] = [];
  for (const [t] of line.matchAll(/"(?:[^"\\]+|\\.)*"\s*:?|[{}]|-?[0-9][0-9.eE+-]*/g)) {
    if (/^[-0-9]/.test(t)) {
      if (!/^(0|[1-9][0-9]*)$/.test(t)) return true;
    } else if (t === "{") open.push(new Set());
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
  if (!isRec(raw) || lexicallyAmbiguous(line))
    return refuse(
      "INVALID_FRAME",
      "a frame is one JSON object with distinct keys and integer counts",
    );
  const format = raw["format"];
  if (format !== CONVERSATION_FORMAT)
    return typeof format === "string" && /^telar\.conversation\/[0-9]+$/.test(format)
      ? refuse("UNSUPPORTED_VERSION", `only ${CONVERSATION_FORMAT} is supported`)
      : refuse("INVALID_FRAME", `format must be ${CONVERSATION_FORMAT}`);
  const kind = raw["kind"];
  const spec = typeof kind === "string" && Object.hasOwn(KINDS, kind) ? KINDS[kind] : undefined;
  if (!spec) return refuse("INVALID_FRAME", "kind is not a telar.conversation/1 kind");
  const bodies = Object.hasOwn(spec, expected.direction) ? spec[expected.direction] : undefined;
  if (!bodies) return refuse("WRONG_DIRECTION", `${String(kind)} travels ${Object.keys(spec)[0]}`);
  const want = readConversationBinding(expected.binding);
  const keys = ["instance", "surface", "seat", "generation"] as const;
  const same = want && keys.every((k) => raw[k] === want[k]);
  if (!same) return refuse("STALE_BINDING", "the frame is not for the current binding");
  if (!isFrame(raw, bodies)) return refuse("INVALID_FRAME", `${String(kind)} fields are invalid`);
  return { ok: true, frame: deepFreeze(raw) };
}

export type UpcasterId = `${string}/upcaster/${string}/${number}`;

export type UpcastData = Readonly<Record<string, unknown>>;

export interface UpcastFact {
  readonly id: string;
  readonly batch: string;
  readonly kind: string;
  readonly payload: unknown;
}

export interface UpcastInput {
  readonly case: string;
  readonly protocol: string;
  readonly state: string;
  readonly from: string;
  readonly to: string;
  readonly data: UpcastData;
  readonly facts: readonly UpcastFact[];
}

export interface Upcast {
  readonly data: UpcastData;
}

export interface Upcaster<Id extends UpcasterId = UpcasterId> {
  readonly id: Id;
  readonly upcast: (input: UpcastInput) => Upcast;
}

export type AnyUpcaster = Upcaster;

export class UpcasterError extends Error {
  override readonly name: string = "UpcasterError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

const UPCASTER_ID_RE = /^[a-z][a-z0-9-]*\/upcaster\/[a-z][a-z0-9-]*\/[1-9][0-9]*$/;

export function isValidUpcasterId(id: string): boolean {
  return UPCASTER_ID_RE.test(id);
}

function isRec(value: unknown): value is UpcastData {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isFact(value: unknown): value is UpcastFact {
  return (
    isRec(value) &&
    typeof value["id"] === "string" &&
    typeof value["batch"] === "string" &&
    typeof value["kind"] === "string"
  );
}

export function decodeUpcastInput(id: string, raw: unknown): UpcastInput {
  const bad = (): never => {
    throw new UpcasterError("INVALID_INPUT", `upcaster ${id} input is not an upcast input`);
  };
  if (!isRec(raw)) return bad();
  const text = (key: string): string => {
    const value = raw[key];
    return typeof value === "string" ? value : bad();
  };
  const { data, facts } = raw;
  if (!isRec(data) || !Array.isArray(facts) || !facts.every(isFact)) return bad();
  return {
    case: text("case"),
    protocol: text("protocol"),
    state: text("state"),
    from: text("from"),
    to: text("to"),
    data,
    facts,
  };
}

export function decodeUpcast(id: string, raw: unknown): Upcast {
  const bad = (why: string): never => {
    throw new UpcasterError("INVALID_UPCAST", `upcaster ${id} ${why}`);
  };
  if (!isRec(raw)) return bad("must return {data}");
  const extra = Object.keys(raw).find((k) => k !== "data");
  if (extra !== undefined) return bad(`returned unknown key ${JSON.stringify(extra)}`);
  if (!isRec(raw["data"])) return bad("must return data as an object");
  return { data: raw["data"] };
}

export function defineUpcaster<const Id extends UpcasterId>(input: {
  readonly id: Id;
  readonly upcast: (input: UpcastInput) => Upcast;
}): Upcaster<Id> {
  if (!isValidUpcasterId(input.id)) {
    throw new UpcasterError(
      "INVALID_UPCASTER",
      `upcaster id ${JSON.stringify(input.id)} must match <installation>/upcaster/<name>/<v>`,
    );
  }
  return Object.freeze({ id: input.id, upcast: input.upcast });
}

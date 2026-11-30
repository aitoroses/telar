import { PluginCallError } from "./install.js";

// The args telar passes to a `hook:<ns>.<name>` send hook and the verdict it reads back.
// telar-core's `SendInput::to_hook_args` and `SendVerdict::from_wire_value` define both;
// docs/design/examples/std-send-hook-vectors.json pins the Rust side and this decoder alike.

export type SendOrigin =
  | { readonly _tag: "Step"; readonly step: string }
  | { readonly _tag: "Seat"; readonly seat: string; readonly role: string };

export type SendHookSubject =
  | {
      readonly _tag: "Message";
      readonly message: string;
      readonly messageKind: string;
      readonly origin?: SendOrigin;
    }
  | { readonly _tag: "Draft"; readonly shape: string; readonly variant?: string };

export interface SendHookCase {
  readonly id: string;
  readonly protocol: string;
  readonly project?: string;
  readonly scope?: string;
}

export interface SendHookSeat {
  readonly id: string;
  readonly role: string;
  readonly labels: Readonly<Record<string, string>>;
}

export interface SendHookArgs {
  readonly subject: SendHookSubject;
  readonly case: SendHookCase;
  readonly toRole: string;
  readonly seat: SendHookSeat;
  readonly rendered: string;
}

export type SendVerdict =
  | { readonly allow: true }
  | { readonly allow: false; readonly reason: string };

type Rec = Readonly<Record<string, unknown>>;

class WireError extends Error {}

function isRec(value: unknown): value is Rec {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function record(value: unknown, path: string, keys?: readonly string[]): Rec {
  if (!isRec(value)) throw new WireError(`${path}: expected an object`);
  for (const key of Object.keys(value)) {
    if (keys !== undefined && !keys.includes(key)) {
      throw new WireError(`${path}.${key}: unexpected field`);
    }
  }
  return value;
}

function text(value: unknown, path: string, nonEmpty: boolean): string {
  if (typeof value !== "string") throw new WireError(`${path}: expected a string`);
  if (nonEmpty && value.length === 0) throw new WireError(`${path}: must not be empty`);
  return value;
}

function name(rec: Rec, key: string, path: string): string {
  return text(rec[key], `${path}.${key}`, true);
}

function optionalName(rec: Rec, key: string, path: string): string | undefined {
  return rec[key] === undefined ? undefined : name(rec, key, path);
}

function origin(value: unknown, path: string): SendOrigin {
  const tag = record(value, path, ["_tag", "step", "seat", "role"])["_tag"];
  if (tag === "Step") {
    const rec = record(value, path, ["_tag", "step"]);
    return { _tag: "Step", step: name(rec, "step", path) };
  }
  if (tag === "Seat") {
    const rec = record(value, path, ["_tag", "seat", "role"]);
    return { _tag: "Seat", seat: name(rec, "seat", path), role: name(rec, "role", path) };
  }
  throw new WireError(`${path}._tag: expected "Step" or "Seat"`);
}

function subject(value: unknown, path: string): SendHookSubject {
  const tag = record(value, path, ["_tag", "message", "messageKind", "origin", "shape", "variant"])[
    "_tag"
  ];
  if (tag === "Message") {
    const rec = record(value, path, ["_tag", "message", "messageKind", "origin"]);
    return {
      _tag: "Message",
      message: name(rec, "message", path),
      messageKind: name(rec, "messageKind", path),
      ...(rec["origin"] === undefined ? {} : { origin: origin(rec["origin"], `${path}.origin`) }),
    };
  }
  if (tag === "Draft") {
    const rec = record(value, path, ["_tag", "shape", "variant"]);
    const variant = optionalName(rec, "variant", path);
    return {
      _tag: "Draft",
      shape: name(rec, "shape", path),
      ...(variant === undefined ? {} : { variant }),
    };
  }
  throw new WireError(`${path}._tag: expected "Message" or "Draft"`);
}

function labels(value: unknown, path: string): Readonly<Record<string, string>> {
  const rec = record(value, path);
  const out: Record<string, string> = {};
  for (const [key, label] of Object.entries(rec)) out[key] = text(label, `${path}.${key}`, false);
  return out;
}

function decode<T>(code: string, read: () => T): T {
  try {
    return read();
  } catch (err) {
    if (err instanceof WireError) throw new PluginCallError(code, err.message);
    throw err;
  }
}

/** Reads the args of a send hook call. Throws `PluginCallError("INVALID_INPUT")` naming the bad field. */
export function decodeSendHookArgs(raw: unknown): SendHookArgs {
  return decode("INVALID_INPUT", () => {
    const rec = record(raw, "args", ["subject", "case", "toRole", "seat", "rendered"]);
    const kase = record(rec["case"], "args.case", ["id", "protocol", "project", "scope"]);
    const seat = record(rec["seat"], "args.seat", ["id", "role", "labels"]);
    const project = optionalName(kase, "project", "args.case");
    const scope = optionalName(kase, "scope", "args.case");
    return {
      subject: subject(rec["subject"], "args.subject"),
      case: {
        id: name(kase, "id", "args.case"),
        protocol: name(kase, "protocol", "args.case"),
        ...(project === undefined ? {} : { project }),
        ...(scope === undefined ? {} : { scope }),
      },
      toRole: name(rec, "toRole", "args"),
      seat: {
        id: name(seat, "id", "args.seat"),
        role: name(seat, "role", "args.seat"),
        labels: labels(seat["labels"], "args.seat.labels"),
      },
      rendered: text(rec["rendered"], "args.rendered", false),
    };
  });
}

/** Reads a send hook verdict as telar-core does. Throws `PluginCallError("INVALID_VERDICT")`. */
export function decodeSendVerdict(raw: unknown): SendVerdict {
  return decode("INVALID_VERDICT", () => {
    const allow = record(raw, "verdict", ["allow", "reason"])["allow"];
    if (allow === true) {
      record(raw, "verdict", ["allow"]);
      return { allow: true };
    }
    if (allow === false) {
      return {
        allow: false,
        reason: name(record(raw, "verdict", ["allow", "reason"]), "reason", "verdict"),
      };
    }
    throw new WireError("verdict.allow: expected a boolean");
  });
}

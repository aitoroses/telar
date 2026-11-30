import type { Read, ReadSeatsFilter } from "./read.js";
import type { ShowCase, ShowSeat } from "./show.js";

export interface WorldProcessRequest {
  readonly executable: string;
  readonly args?: readonly string[];
  readonly stdin?: string;
  readonly env?: Readonly<Record<string, string>>;
  readonly cwd?: string;
}

export interface WorldProcessResult {
  readonly exitCode: number;
  readonly stdout: string;
  readonly stderr: string;
  readonly startedAt: string;
  readonly endedAt: string;
}

export interface WorldPowers {
  readonly process: (req: WorldProcessRequest) => WorldProcessResult;
  readonly read: Read;
}

export class PowerError extends Error {
  override readonly name: string = "PowerError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

function isRec(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function hostRead(request: Readonly<Record<string, unknown>>): unknown {
  const bridge: unknown = Reflect.get(globalThis, "__telar_read");
  if (typeof bridge !== "function") {
    throw new PowerError(
      "GRANT_REFUSED",
      'read is not granted; declare capabilities: ["read"] and set roster.grants[<namespace>].read to true',
    );
  }
  const rawReply: unknown = Reflect.apply(bridge, undefined, [JSON.stringify(request)]);
  if (typeof rawReply !== "string") {
    throw new PowerError("POWER_ERROR", "host read bridge returned a non-string reply");
  }
  const parsed: unknown = JSON.parse(rawReply);
  if (!isRec(parsed)) {
    throw new PowerError("POWER_ERROR", "host read bridge returned invalid JSON");
  }
  if (parsed["ok"] !== true) {
    const code = typeof parsed["code"] === "string" ? parsed["code"] : "POWER_ERROR";
    const message = typeof parsed["message"] === "string" ? parsed["message"] : "read failed";
    throw new PowerError(code, message);
  }
  return parsed["value"];
}

const hasStrings = (v: Readonly<Record<string, unknown>>, keys: readonly string[]): boolean =>
  keys.every((k) => typeof v[k] === "string");

function isShowCase(v: unknown): v is ShowCase {
  return isRec(v) && hasStrings(v, ["id", "protocol", "state", "phase"]) && isRec(v["data"]);
}

function isShowSeat(v: unknown): v is ShowSeat {
  return isRec(v) && hasStrings(v, ["id", "role", "phase"]) && isRec(v["binding"]);
}

function readReply<T>(value: unknown, guard: (v: unknown) => v is T): readonly T[] {
  if (Array.isArray(value) && value.every(guard)) return value;
  throw new PowerError("POWER_ERROR", "host read bridge returned an unexpected value");
}

const HOST_READ: Read = Object.freeze({
  case: (id: string): ShowCase | undefined => {
    const value = hostRead({ op: "case", id });
    return value === null ? undefined : readReply([value], isShowCase)[0];
  },
  lineage: (id: string) => readReply(hostRead({ op: "lineage", id }), isShowCase),
  seats: (filter: ReadSeatsFilter = {}) =>
    readReply(
      hostRead({
        op: "seats",
        ...(filter.role !== undefined ? { role: filter.role } : {}),
        ...(filter.eligibleFor !== undefined ? { eligibleFor: filter.eligibleFor } : {}),
      }),
      isShowSeat,
    ),
});

/** The host grants each call under `roster.grants[<namespace>]` of the piece it is calling. */
export function hostWorldPowers(): WorldPowers {
  return Object.freeze({
    read: HOST_READ,
    process(req: WorldProcessRequest): WorldProcessResult {
      const bridge: unknown = Reflect.get(globalThis, "__telar_process");
      if (typeof bridge !== "function") {
        throw new PowerError(
          "GRANT_REFUSED",
          `process power for ${JSON.stringify(req.executable)} is not granted; declare capabilities: ["process"] and grant the executable in roster.grants`,
        );
      }
      const rawReply: unknown = Reflect.apply(bridge, undefined, [JSON.stringify(req)]);
      if (typeof rawReply !== "string") {
        throw new PowerError("POWER_ERROR", "host process bridge returned a non-string reply");
      }
      const parsed: unknown = JSON.parse(rawReply);
      if (!isRec(parsed)) {
        throw new PowerError("POWER_ERROR", "host process bridge returned invalid JSON");
      }
      if (parsed["ok"] !== true) {
        const code = typeof parsed["code"] === "string" ? parsed["code"] : "POWER_ERROR";
        const message =
          typeof parsed["message"] === "string" ? parsed["message"] : "process call failed";
        throw new PowerError(code, message);
      }
      const exitCode = typeof parsed["exitCode"] === "number" ? parsed["exitCode"] : 1;
      const stdout = typeof parsed["stdout"] === "string" ? parsed["stdout"] : "";
      const stderr = typeof parsed["stderr"] === "string" ? parsed["stderr"] : "";
      const startedAt = parsed["startedAt"];
      const endedAt = parsed["endedAt"];
      if (typeof startedAt !== "string" || !startedAt || typeof endedAt !== "string" || !endedAt) {
        throw new PowerError("POWER_ERROR", "process reply requires non-empty startedAt/endedAt");
      }
      return { exitCode, stdout, stderr, startedAt, endedAt };
    },
  });
}

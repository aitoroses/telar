export interface WorldProcessRequest {
  readonly executable: string;
  readonly args?: readonly string[];
  readonly stdin?: string;
  readonly env?: Readonly<Record<string, string>>;
}

export interface WorldProcessResult {
  readonly exitCode: number;
  readonly stdout: string;
  readonly stderr: string;
  readonly startedAt: string;
  readonly endedAt: string;
}

export type WorldHttpMethod = "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD";

export interface WorldNetworkRequest {
  readonly url: string;
  readonly method?: WorldHttpMethod;
  readonly headers?: Readonly<Record<string, string>>;
  readonly body?: string;
  readonly timeoutMs?: number;
}

export interface WorldNetworkResponse {
  readonly status: number;
  /** Lowercased header names; repeated headers (except set-cookie) are joined with ", ". */
  readonly headers: Readonly<Record<string, string>>;
  readonly body: string;
  readonly startedAt: string;
  readonly endedAt: string;
}

export interface WorldPowers {
  readonly process: (req: WorldProcessRequest) => WorldProcessResult;
  readonly network: (req: WorldNetworkRequest) => WorldNetworkResponse;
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

function callBridge(
  globalName: string,
  missingMessage: string,
  req: unknown,
): Readonly<Record<string, unknown>> {
  const bridge: unknown = Reflect.get(globalThis, globalName);
  if (typeof bridge !== "function") {
    throw new PowerError("GRANT_REFUSED", missingMessage);
  }
  const rawReply: unknown = Reflect.apply(bridge, undefined, [JSON.stringify(req)]);
  if (typeof rawReply !== "string") {
    throw new PowerError("POWER_ERROR", `host ${globalName} bridge returned a non-string reply`);
  }
  const parsed: unknown = JSON.parse(rawReply);
  if (!isRec(parsed)) {
    throw new PowerError("POWER_ERROR", `host ${globalName} bridge returned invalid JSON`);
  }
  if (parsed["ok"] !== true) {
    const code = typeof parsed["code"] === "string" ? parsed["code"] : "POWER_ERROR";
    const message =
      typeof parsed["message"] === "string" ? parsed["message"] : `${globalName} call failed`;
    throw new PowerError(code, message);
  }
  return parsed;
}

function readTiming(parsed: Readonly<Record<string, unknown>>): {
  readonly startedAt: string;
  readonly endedAt: string;
} {
  const startedAt = parsed["startedAt"];
  const endedAt = parsed["endedAt"];
  if (typeof startedAt !== "string" || !startedAt || typeof endedAt !== "string" || !endedAt) {
    throw new PowerError("POWER_ERROR", "host power reply requires non-empty startedAt/endedAt");
  }
  return { startedAt, endedAt };
}

function readHeaders(raw: unknown): Readonly<Record<string, string>> {
  if (!isRec(raw)) return {};
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(raw)) {
    if (typeof v === "string") out[k.toLowerCase()] = v;
  }
  return out;
}

export function hostWorldPowers(): WorldPowers {
  return Object.freeze({
    process(req: WorldProcessRequest): WorldProcessResult {
      const parsed = callBridge(
        "__telar_process",
        `process power for ${JSON.stringify(req.executable)} is not granted; declare capabilities: ["process"] and grant the executable in roster.grants`,
        req,
      );
      const exitCode = typeof parsed["exitCode"] === "number" ? parsed["exitCode"] : 1;
      const stdout = typeof parsed["stdout"] === "string" ? parsed["stdout"] : "";
      const stderr = typeof parsed["stderr"] === "string" ? parsed["stderr"] : "";
      return { exitCode, stdout, stderr, ...readTiming(parsed) };
    },
    network(req: WorldNetworkRequest): WorldNetworkResponse {
      const parsed = callBridge(
        "__telar_network",
        `network power for ${JSON.stringify(req.url)} is not granted; declare capabilities: ["network"] and grant the origin in roster.grants`,
        req,
      );
      const status = parsed["status"];
      if (typeof status !== "number" || !Number.isInteger(status) || status < 100 || status > 599) {
        throw new PowerError("POWER_ERROR", "network reply requires an HTTP status 100..=599");
      }
      const body = typeof parsed["body"] === "string" ? parsed["body"] : "";
      return { status, headers: readHeaders(parsed["headers"]), body, ...readTiming(parsed) };
    },
  });
}

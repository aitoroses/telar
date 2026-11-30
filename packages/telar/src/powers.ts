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
  /** Absolute path of `config` and of each root granted under `roster.grants[<namespace>].roots`. */
  readonly roots: Readonly<Record<string, string>>;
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

/** The host grants each call under `roster.grants[<namespace>]` of the piece it is calling. */
function hostRoots(): Readonly<Record<string, string>> {
  const bridge: unknown = Reflect.get(globalThis, "__telar_roots");
  if (typeof bridge !== "function") {
    return Object.freeze({});
  }
  const raw: unknown = Reflect.apply(bridge, undefined, []);
  const parsed: unknown = typeof raw === "string" ? JSON.parse(raw) : undefined;
  if (!isRec(parsed)) {
    throw new PowerError("POWER_ERROR", "host roots bridge returned invalid JSON");
  }
  const roots: Record<string, string> = {};
  for (const [name, path] of Object.entries(parsed)) {
    if (typeof path !== "string") {
      throw new PowerError("POWER_ERROR", `host root ${name} is not a path`);
    }
    roots[name] = path;
  }
  return Object.freeze(roots);
}

export function hostWorldPowers(): WorldPowers {
  return Object.freeze({
    get roots(): Readonly<Record<string, string>> {
      return hostRoots();
    },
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

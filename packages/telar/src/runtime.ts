import { hostWorldPowers, type WorldPowers } from "./powers.js";
import { readSeatRef, validateStandard } from "./runner.js";
import type { RunnerOptionValidation, RunnerSeatRef } from "./runner.js";
import type { StandardSchema } from "./standard-schema.js";

export type RuntimeId = `${string}/runtime/${string}/${number}`;
export type SessionRef = string;
export type RuntimeMode = "turn" | "live";
export interface Profile<C = Readonly<Record<string, unknown>>> {
  readonly runtime: RuntimeId;
  readonly account: string;
  readonly cfg: C;
}
export interface TokenUsage {
  readonly input: number;
  readonly output: number;
  readonly cacheRead?: number | undefined;
  readonly cacheWrite?: number | undefined;
  readonly thought?: number | undefined;
}
interface DoneBase {
  readonly session: SessionRef;
  readonly usage: TokenUsage;
  readonly costUsd?: number | undefined;
}
export type TurnOutcome =
  | (DoneBase & { readonly kind: "done"; readonly text: string })
  | (DoneBase & { readonly kind: "asked"; readonly question: string })
  | {
      readonly kind: "limited";
      readonly session?: SessionRef | undefined;
      readonly retryAfter?: string | undefined;
      readonly reason?: string | undefined;
      readonly usage?: TokenUsage | undefined;
      readonly costUsd?: number | undefined;
    }
  | {
      readonly kind: "failed";
      readonly session?: SessionRef | undefined;
      readonly reason: string;
      readonly usage?: TokenUsage | undefined;
      readonly costUsd?: number | undefined;
    };
export interface RuntimeStartSpec {
  readonly transport: "acp";
  readonly executable: string;
  readonly args?: readonly string[] | undefined;
  readonly env?: Readonly<Record<string, string>> | undefined;
  readonly cwd?: string | undefined;
  readonly timeoutMs?: number | undefined;
  readonly promptPrefix?: string | undefined;
}
type RtPt = "runtime:start" | "runtime:outcome" | "runtime:end" | "runtime:transcript-path";
export type AnyRuntime = Pick<
  RuntimePlugin<RuntimeId, unknown>,
  "id" | "modes" | "admitCfg" | "dispatch"
>;
export interface RuntimePlugin<
  Id extends RuntimeId = RuntimeId,
  C = Readonly<Record<string, unknown>>,
> {
  readonly id: Id;
  readonly modes: readonly [RuntimeMode, ...RuntimeMode[]];
  readonly cfg: StandardSchema<C>;
  readonly start: (
    input: {
      readonly session: SessionRef;
      readonly profile: Profile<C>;
      readonly workspace: string;
      readonly prompt: string;
      readonly seat: RunnerSeatRef;
    },
    powers?: WorldPowers,
  ) => RuntimeStartSpec;
  readonly outcome: (input: {
    readonly profile: Profile<C>;
    readonly session?: SessionRef | undefined;
    readonly text: string;
    readonly currentModel?: string | undefined;
    readonly asked?: string | undefined;
    readonly promptResult?: unknown;
    readonly error?: string | undefined;
    readonly rpcError?:
      | {
          readonly code?: number | undefined;
          readonly message?: string | undefined;
          readonly data?: unknown;
        }
      | undefined;
  }) => TurnOutcome;
  readonly end?: (
    input: {
      readonly seat: RunnerSeatRef;
      readonly profile: Profile<C>;
      readonly session?: SessionRef | undefined;
      readonly workspace: string;
    },
    powers?: WorldPowers,
  ) => void;
  readonly transcriptPath?: (
    profile: Profile<C>,
    session: SessionRef,
    workspace: string,
  ) => string | undefined;
  readonly admitCfg: (raw: unknown) => RunnerOptionValidation<C>;
  readonly dispatch: (point: RtPt, args: unknown, powers?: WorldPowers) => unknown;
}
export class RuntimeError extends Error {
  override readonly name = "RuntimeError";
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}
export const isValidRuntimeId = (id: string): boolean =>
  /^[a-z][a-z0-9.-]*\/runtime\/[a-z][a-z0-9-]*\/[1-9][0-9]*$/.test(id);
const isRec = (v: unknown): v is Readonly<Record<string, unknown>> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const str = (o: Readonly<Record<string, unknown>>, k: string): string | undefined =>
  typeof o[k] === "string" && o[k].length > 0 ? o[k] : undefined;

export function defineRuntime<const Id extends RuntimeId, C>(
  input: Omit<RuntimePlugin<Id, C>, "start" | "end" | "admitCfg" | "dispatch"> & {
    readonly start: (
      input: Parameters<RuntimePlugin<Id, C>["start"]>[0],
      powers: WorldPowers,
    ) => RuntimeStartSpec;
    readonly end?: (
      input: Parameters<NonNullable<RuntimePlugin<Id, C>["end"]>>[0],
      powers: WorldPowers,
    ) => void;
  },
): RuntimePlugin<Id, C> {
  if (!isValidRuntimeId(input.id)) throw new RuntimeError("INVALID_RUNTIME", `invalid ${input.id}`);
  const admitCfg = (raw: unknown): RunnerOptionValidation<C> => {
    const res = validateStandard(input.cfg, raw ?? {});
    if (res.ok === "async") throw new RuntimeError("INVALID_RUNTIME", `${input.id} cfg async`);
    return res;
  };
  const start: RuntimePlugin<Id, C>["start"] = (a, powers = hostWorldPowers()) =>
    input.start(a, powers);
  const end: RuntimePlugin<Id, C>["end"] = input.end
    ? (a, powers = hostWorldPowers()) => {
        input.end?.(a, powers);
      }
    : undefined;
  const dispatch: RuntimePlugin<Id, C>["dispatch"] = (pt, a, powers = hostWorldPowers()) => {
    if (pt === "runtime:end" && input.end === undefined) return {};
    const p = isRec(a) && isRec(a["profile"]) ? a["profile"] : undefined;
    const acc = p ? str(p, "account") : undefined;
    if (!isRec(a) || !p || !acc) throw new RuntimeError("INVALID_INPUT", `${pt} needs profile`);
    const c = admitCfg(p["cfg"]);
    if (!c.ok) throw new RuntimeError("INVALID_SEATING", c.issues[0]?.message ?? "invalid cfg");
    const profile: Profile<C> = { runtime: input.id, account: acc, cfg: c.value };
    const session = str(a, "session");
    const ws = typeof a["workspace"] === "string" ? a["workspace"] : "";
    if (pt === "runtime:start") {
      const prompt = a["prompt"];
      if (!session || typeof prompt !== "string") throw new RuntimeError("INVALID_INPUT", "prompt");
      return input.start(
        { session, profile, workspace: ws, prompt, seat: readSeatRef(a["seat"]) },
        powers,
      );
    }
    if (pt === "runtime:end") {
      input.end?.({ seat: readSeatRef(a["seat"]), profile, session, workspace: ws }, powers);
      return {};
    }
    if (pt === "runtime:outcome") {
      const text = typeof a["text"] === "string" ? a["text"] : "";
      const [cm, asked, err, pr] = [
        str(a, "currentModel"),
        str(a, "asked"),
        str(a, "error"),
        a["promptResult"],
      ];
      const rawRe = isRec(a["rpcError"]) ? a["rpcError"] : undefined;
      const rpcError = rawRe
        ? {
            code: typeof rawRe["code"] === "number" ? rawRe["code"] : undefined,
            message: str(rawRe, "message"),
            data: rawRe["data"],
          }
        : undefined;
      return input.outcome({
        profile,
        session,
        text,
        currentModel: cm,
        asked,
        promptResult: pr,
        error: err,
        rpcError,
      });
    }
    if (!session) throw new RuntimeError("INVALID_INPUT", "session required");
    return { path: input.transcriptPath?.(profile, session, ws) ?? null };
  };
  return Object.freeze({
    id: input.id,
    modes: input.modes,
    cfg: input.cfg,
    start,
    outcome: input.outcome,
    ...(end !== undefined ? { end } : {}),
    ...(input.transcriptPath !== undefined ? { transcriptPath: input.transcriptPath } : {}),
    admitCfg,
    dispatch,
  });
}

import { hostWorldPowers, type WorldPowers } from "./powers.js";
import { RunnerError, readDebts, readSeatRef, validateStandard } from "./runner.js";
import type { RunnerDebt, RunnerOptionValidation, RunnerSeatRef } from "./runner.js";
import type { StandardSchema } from "./standard-schema.js";

export type RuntimeId = `${string}/runtime/${string}/${number}`;
export type SessionRef = string;
export type RuntimeMode = "turn" | "live";
export interface Profile<C = Readonly<Record<string, unknown>>> {
  readonly runtime: RuntimeId;
  readonly group?: string | undefined;
  readonly account: string;
  readonly cfg: C;
}
export interface TokenUsage {
  readonly input: number;
  readonly output: number;
  readonly cacheRead?: number | undefined;
  readonly cacheWrite?: number | undefined;
  readonly thought?: number | undefined;
  readonly cacheWrite1h?: number | undefined;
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
export interface RuntimeResumeCommand {
  readonly executable: string;
  readonly args?: readonly string[] | undefined;
  readonly env?: Readonly<Record<string, string>> | undefined;
  readonly cwd?: string | undefined;
}
export type TranscriptSelector =
  | {
      readonly kind: "exact";
      readonly root: string;
      readonly rootEnv: string;
      readonly relative: string;
    }
  | {
      readonly kind: "dated";
      readonly root: string;
      readonly rootEnv: string;
      readonly dir: string;
      readonly prefix: string;
      readonly suffix: string;
    };
export interface RuntimeSinceResult {
  readonly usage?: TokenUsage | undefined;
  readonly costUsd?: number | undefined;
}
type RtPt =
  | "runtime:start"
  | "runtime:outcome"
  | "runtime:transcript-path"
  | "runtime:resume-cmd"
  | "runtime:since"
  | "runtime:end";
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
      /** The seat's waiting debts at this pass, the same set the prompt names; `[]` when none. */
      readonly debts: readonly RunnerDebt[];
    },
    powers: WorldPowers,
  ) => RuntimeStartSpec;
  readonly outcome: (input: {
    readonly profile: Profile<C>;
    readonly session?: SessionRef | undefined;
    readonly text: string;
    readonly currentModel?: string | undefined;
    readonly asked?: string | undefined;
    readonly cancelled?: boolean | undefined;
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
  end?: (
    input: {
      readonly profile: Profile<C>;
      readonly session?: SessionRef | undefined;
      readonly workspace: string;
      readonly seat: RunnerSeatRef;
    },
    powers: WorldPowers,
  ) => void;
  readonly transcriptPath?: (
    profile: Profile<C>,
    session: SessionRef,
    workspace: string,
    context?: { readonly cwd: string },
  ) => string | TranscriptSelector | undefined;
  readonly resumeCmd?: (
    p: Profile<C>,
    s: SessionRef,
    ws: string,
    context?: {
      readonly seat: RunnerSeatRef;
      readonly powers: Pick<WorldPowers, "read" | "roots">;
    },
  ) => RuntimeResumeCommand | undefined;
  readonly since?: (
    p: Profile<C>,
    s: SessionRef,
    ws: string,
    afterMs: number,
    transcript?: string,
    context?: { readonly cwd: string; readonly throughMs: number; readonly priorLines: number },
  ) => RuntimeSinceResult | undefined;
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
const badCtx = (pt: RtPt): never => {
  throw new RuntimeError("INVALID_INPUT", `${pt} context is invalid`);
};
const readCwd = (pt: RtPt, raw: unknown): { readonly cwd: string } | undefined => {
  if (raw === undefined || raw === null) return undefined;
  const cwd = isRec(raw) ? str(raw, "cwd") : undefined;
  return cwd?.startsWith("/") ? { cwd } : badCtx(pt);
};
const readSinceCtx = (raw: unknown, afterMs: number) => {
  const c = readCwd("runtime:since", raw);
  if (!c || !isRec(raw)) return undefined;
  const [through, prior] = [raw["throughMs"], raw["priorLines"]];
  const ok = Number.isSafeInteger(prior) && typeof prior === "number" && prior >= 0;
  if (!ok || typeof through !== "number" || !(through >= afterMs)) return badCtx("runtime:since");
  return { cwd: c.cwd, throughMs: through, priorLines: prior };
};
const startDebts = (raw: unknown): readonly RunnerDebt[] => {
  try {
    return readDebts(raw, "runtime:start");
  } catch (e) {
    if (e instanceof RunnerError) throw new RuntimeError(e.code, e.message);
    throw e;
  }
};

export function defineRuntime<const Id extends RuntimeId, C>(
  input: Omit<RuntimePlugin<Id, C>, "admitCfg" | "dispatch">,
): RuntimePlugin<Id, C> {
  if (!isValidRuntimeId(input.id)) throw new RuntimeError("INVALID_RUNTIME", `invalid ${input.id}`);
  const admitCfg = (raw: unknown): RunnerOptionValidation<C> => {
    const res = validateStandard(input.cfg, raw ?? {});
    if (res.ok === "async") throw new RuntimeError("INVALID_RUNTIME", `${input.id} cfg async`);
    return res;
  };
  const dispatch: RuntimePlugin<Id, C>["dispatch"] = (pt, a, powers) => {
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
      const seat = readSeatRef(a["seat"]);
      const debts = startDebts(a["debts"]);
      return input.start(
        { session, profile, workspace: ws, prompt, seat, debts },
        powers ?? hostWorldPowers(),
      );
    }
    if (pt === "runtime:end") {
      input.end?.(
        { profile, session, workspace: ws, seat: readSeatRef(a["seat"]) },
        powers ?? hostWorldPowers(),
      );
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
        cancelled: a["cancelled"] === true ? true : undefined,
        promptResult: pr,
        error: err,
        rpcError,
      });
    }
    if (!session) throw new RuntimeError("INVALID_INPUT", "session required");
    if (pt === "runtime:resume-cmd") {
      if (!("seat" in a)) return input.resumeCmd?.(profile, session, ws) ?? null;
      const seat = Object.freeze(readSeatRef(a["seat"]));
      if (!seat.installation || !seat.seat || !seat.role)
        throw new RuntimeError("INVALID_INPUT", "runtime:resume-cmd seat needs non-empty ids");
      const all = powers ?? hostWorldPowers();
      const view = Object.freeze({
        read: all.read,
        get roots() {
          return all.roots;
        },
      });
      const context = Object.freeze({ seat, powers: view });
      return input.resumeCmd?.(profile, session, ws, context) ?? null;
    }
    if (pt === "runtime:transcript-path") {
      const ctx = readCwd(pt, a["context"]);
      const found = input.transcriptPath?.(profile, session, ws, ctx);
      return typeof found === "object" ? { selector: found } : { path: found ?? null };
    }
    const afterMs = Number(a["afterMs"]);
    if (!Number.isFinite(afterMs))
      throw new RuntimeError("INVALID_INPUT", "afterMs must be a finite number");
    const tr = typeof a["transcript"] === "string" ? a["transcript"] : undefined;
    const ctx = readSinceCtx(a["context"], afterMs);
    return input.since?.(profile, session, ws, afterMs, tr, ctx) ?? null;
  };
  return Object.freeze({ ...input, admitCfg, dispatch });
}

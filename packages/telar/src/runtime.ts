import { hostWorldPowers, type WorldPowers } from "./powers.js";
import { RunnerError, readDebts, readSeatRef, validateStandard } from "./runner.js";
import type { RunnerDebt, RunnerOptionValidation, RunnerSeatRef } from "./runner.js";
import type { StandardSchema } from "./standard-schema.js";
import {
  readConversationChanges,
  readConversationItems,
  type ConversationItem,
} from "./conversation.js";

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
  readonly transcriptRootEnv?: string | undefined;
}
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
  | "runtime:history"
  | "runtime:end";
export type AnyRuntime = Pick<
  RuntimePlugin<RuntimeId, unknown>,
  "id" | "modes" | "history" | "admitCfg" | "dispatch"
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
  ) => string | undefined;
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
  readonly history?: (input: {
    readonly session: SessionRef;
    readonly cwd: string;
    readonly transcript: string;
    readonly reducer?:
      | {
          readonly phase: "stage";
          readonly stageId: string;
          readonly line: number;
          readonly reset: boolean;
          readonly final: boolean;
          readonly hashCap?: number | undefined;
          readonly maxBytes?: number | undefined;
        }
      | {
          readonly phase: "keys";
          readonly stageId?: string | undefined;
          readonly line: number;
          readonly maxBytes?: number | undefined;
        }
      | {
          readonly phase: "items";
          readonly stageId?: string | undefined;
          readonly line: number;
          readonly seen: readonly string[];
          readonly aliases: Readonly<Record<string, string>>;
          readonly aliasHandles?:
            | readonly (readonly [number, string, number, number])[]
            | undefined;
          readonly localExtLinks?: readonly (readonly [number, number])[] | undefined;
          readonly moreInputs?: boolean | undefined;
          readonly maxBytes?: number | undefined;
          readonly maxChanges?: number | undefined;
        }
      | {
          readonly phase: "reduce";
          readonly stageId?: string | undefined;
          readonly hashCap?: number | undefined;
          readonly line: number;
          readonly nextOrder: number;
          readonly seen: readonly string[];
          readonly aliases: Readonly<Record<string, string>>;
          readonly aliasHandles?:
            | readonly (readonly [number, string, number, number])[]
            | undefined;
          readonly localExtLinks?: readonly (readonly [number, number])[] | undefined;
          readonly items: Readonly<
            Record<
              string,
              { readonly order: number; readonly hash: string; readonly owner: string }
            >
          >;
          readonly ownerPool?: readonly string[] | undefined;
          readonly itemMeta?:
            | readonly (readonly [string, string, number, number, number, string, number])[]
            | undefined;
          readonly moreInputs?: boolean | undefined;
          readonly maxBytes?: number | undefined;
          readonly maxChanges?: number | undefined;
          readonly maxChangeBytes?: number | undefined;
        }
      | {
          readonly phase: "pull";
          readonly stageId: string;
          readonly line: number;
          readonly maxBytes: number;
        }
      | {
          readonly phase: "drop";
          readonly stageIds: readonly string[];
          readonly line: number;
        }
      | undefined;
  }) =>
    | readonly ConversationItem[]
    | {
        readonly phase: "stage";
        readonly accepted: true;
        readonly hashedBytes: number;
        readonly keys?:
          | {
              readonly lines: number;
              readonly hasVisible: boolean;
              readonly replayKeys: readonly string[];
              readonly aliasKeys: readonly string[];
              readonly done?: boolean | undefined;
            }
          | undefined;
      }
    | {
        readonly phase: "keys";
        readonly lines: number;
        readonly hasVisible: boolean;
        readonly replayKeys: readonly string[];
        readonly aliasKeys: readonly string[];
        readonly done?: boolean | undefined;
      }
    | {
        readonly phase: "items";
        readonly itemKeys: readonly string[];
        readonly itemPool?: readonly string[] | undefined;
        readonly itemRefs?: readonly (readonly [string, string, number, number])[] | undefined;
        readonly admittedLines?: number | undefined;
        readonly done?: boolean | undefined;
      }
    | {
        readonly phase: "reduce";
        readonly done: false;
        readonly hashedBytes: number;
        readonly seenDelta?: readonly string[] | undefined;
        readonly aliasDelta?: Readonly<Record<string, string>> | undefined;
        readonly aliasDeltaCompact?:
          | readonly (readonly [string, number, string, number])[]
          | undefined;
        readonly itemDelta?:
          | Readonly<
              Record<
                string,
                { readonly order: number; readonly hash: string; readonly owner: string }
              >
            >
          | undefined;
        readonly deltaPool?: readonly string[] | undefined;
        readonly itemDeltaCompact?:
          | readonly (readonly [string, string, number, number, number, string, number])[]
          | undefined;
      }
    | {
        readonly phase: "reduce";
        readonly done?: true | undefined;
        readonly hashedBytes?: number | undefined;
        readonly line: number;
        readonly nextOrder: number;
        readonly seenDelta: readonly string[];
        readonly aliasDelta: Readonly<Record<string, string>>;
        readonly aliasDeltaCompact?:
          | readonly (readonly [string, number, string, number])[]
          | undefined;
        readonly itemDelta: Readonly<
          Record<string, { readonly order: number; readonly hash: string; readonly owner: string }>
        >;
        readonly deltaPool?: readonly string[] | undefined;
        readonly itemDeltaCompact?:
          | readonly (readonly [string, string, number, number, number, string, number])[]
          | undefined;
        readonly changes: readonly ConversationItem[];
        readonly changeCount?: number | undefined;
        readonly changeBytes?: number | undefined;
      }
    | {
        readonly phase: "pull";
        readonly done: boolean;
        readonly chunks: readonly {
          readonly index: number;
          readonly id: string;
          readonly anchorPrefix?: string | undefined;
          readonly anchorIdx?: number | undefined;
          readonly slot?: number | undefined;
          readonly order: number;
          readonly revision: number;
          readonly role: ConversationItem["role"];
          readonly text: string;
          readonly complete: boolean;
        }[];
      }
    | {
        readonly phase: "drop";
        readonly dropped: number;
        readonly confirmed?: readonly string[] | undefined;
      };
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
const badContext = (pt: RtPt): never => {
  throw new RuntimeError("INVALID_INPUT", `${pt} context is invalid`);
};
const readCwd = (pt: RtPt, raw: unknown): { readonly cwd: string } => {
  const cwd = isRec(raw) ? str(raw, "cwd") : undefined;
  return cwd?.startsWith("/") ? { cwd } : badContext(pt);
};
const readSinceContext = (raw: unknown, afterMs: number) => {
  const { cwd } = readCwd("runtime:since", raw);
  const [throughMs, priorLines] = isRec(raw) ? [raw["throughMs"], raw["priorLines"]] : [];
  const okLines = typeof priorLines === "number" && Number.isSafeInteger(priorLines);
  const okThrough = typeof throughMs === "number" && Number.isFinite(throughMs);
  if (!okLines || priorLines < 0 || !okThrough || throughMs < afterMs)
    return badContext("runtime:since");
  return { cwd, throughMs, priorLines };
};
const isPhysical = (cwd: string) =>
  cwd === "/" ||
  cwd
    .split("/")
    .slice(1)
    .every((p) => p !== "" && p !== "." && p !== ".." && !p.includes("\0"));
const isSafeCount = (v: unknown): v is number =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= 0;
const isSafeHandle = (v: unknown): v is number =>
  typeof v === "number" && Number.isSafeInteger(v) && v >= -65_536;
const readOptHandle = (
  raw: Readonly<Record<string, unknown>>,
  k: string,
): number | null | undefined => {
  if (!Object.hasOwn(raw, k) || raw[k] === undefined) return undefined;
  return isSafeHandle(raw[k]) ? raw[k] : null;
};
const readOptTuples = <T>(
  raw: Readonly<Record<string, unknown>>,
  k: string,
  parse: (e: unknown) => T | undefined,
): readonly T[] | null | undefined => {
  if (!Object.hasOwn(raw, k) || raw[k] === undefined) return undefined;
  const v = raw[k];
  if (!Array.isArray(v)) return null;
  const out: T[] = [];
  for (const e of v) {
    const item = parse(e);
    if (item === undefined) return null;
    out.push(item);
  }
  return Object.freeze(out);
};
const readOptAliasHandles = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptTuples(raw, k, (e) =>
    Array.isArray(e) &&
    e.length === 4 &&
    isSafeCount(e[0]) &&
    typeof e[1] === "string" &&
    isSafeHandle(e[2]) &&
    e[2] < 0 &&
    isSafeCount(e[3])
      ? Object.freeze([e[0], e[1], e[2], e[3]] as const)
      : undefined,
  );
const readOptLocalExtLinks = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptTuples(raw, k, (e) =>
    Array.isArray(e) && e.length === 2 && isSafeCount(e[0]) && isSafeHandle(e[1]) && e[1] < 0
      ? Object.freeze([e[0], e[1]] as const)
      : undefined,
  );
const readOptAliasDeltaCompact = (raw: Readonly<Record<string, unknown>>, k: string) =>
  readOptTuples(raw, k, (e) =>
    Array.isArray(e) &&
    e.length === 4 &&
    typeof e[0] === "string" &&
    isSafeHandle(e[1]) &&
    typeof e[2] === "string" &&
    isSafeHandle(e[3])
      ? Object.freeze([e[0], e[1], e[2], e[3]] as const)
      : undefined,
  );
const readStrList = (raw: unknown): readonly string[] | undefined => {
  if (!Array.isArray(raw)) return undefined;
  const out: string[] = [];
  for (let i = 0; i < raw.length; i += 1) {
    const v: unknown = raw[i];
    if (typeof v !== "string") return undefined;
    out.push(v);
  }
  return Object.freeze(out);
};
const readStrMap = (raw: unknown): Readonly<Record<string, string>> | undefined => {
  if (!isRec(raw)) return undefined;
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(raw)) {
    if (typeof v !== "string") return undefined;
    out[k] = v;
  }
  return Object.freeze(out);
};
const readItemMetaMap = (
  raw: unknown,
):
  | Readonly<
      Record<string, { readonly order: number; readonly hash: string; readonly owner: string }>
    >
  | undefined => {
  if (!isRec(raw)) return undefined;
  const out: Record<
    string,
    { readonly order: number; readonly hash: string; readonly owner: string }
  > = {};
  for (const [k, v] of Object.entries(raw)) {
    if (
      !isRec(v) ||
      !isSafeCount(v["order"]) ||
      typeof v["hash"] !== "string" ||
      typeof v["owner"] !== "string"
    )
      return undefined;
    out[k] = Object.freeze({ order: v["order"], hash: v["hash"], owner: v["owner"] });
  }
  return Object.freeze(out);
};
type HistoryReducerReq = NonNullable<
  Parameters<NonNullable<RuntimePlugin["history"]>>[0]["reducer"]
>;
const readOptStageId = (raw: Readonly<Record<string, unknown>>): string | null | undefined => {
  if (!Object.hasOwn(raw, "stageId") || raw["stageId"] === undefined) return undefined;
  return typeof raw["stageId"] === "string" && raw["stageId"].length > 0 ? raw["stageId"] : null;
};
const readOptCount = (
  raw: Readonly<Record<string, unknown>>,
  k: string,
): number | null | undefined => {
  if (!Object.hasOwn(raw, k) || raw[k] === undefined) return undefined;
  return isSafeCount(raw[k]) ? raw[k] : null;
};
const readOptBool = (
  raw: Readonly<Record<string, unknown>>,
  k: string,
): boolean | null | undefined => {
  if (!Object.hasOwn(raw, k) || raw[k] === undefined) return undefined;
  return typeof raw[k] === "boolean" ? raw[k] : null;
};
const readReducerInput = (raw: unknown): HistoryReducerReq | undefined => {
  if (!isRec(raw) || !isSafeCount(raw["line"])) return undefined;
  const phase = raw["phase"];
  if (phase === "drop") {
    const stageIds = readStrList(raw["stageIds"]);
    if (!stageIds) return undefined;
    return Object.freeze({ phase: "drop", stageIds, line: raw["line"] });
  }
  if (phase === "stage") {
    const stageId = raw["stageId"];
    const reset = raw["reset"];
    const fin = raw["final"];
    const hashCap = readOptCount(raw, "hashCap");
    const maxBytes = readOptCount(raw, "maxBytes");
    if (
      typeof stageId !== "string" ||
      stageId.length === 0 ||
      typeof reset !== "boolean" ||
      typeof fin !== "boolean" ||
      hashCap === null ||
      maxBytes === null
    )
      return undefined;
    return Object.freeze({
      phase: "stage",
      stageId,
      line: raw["line"],
      reset,
      final: fin,
      ...(hashCap === undefined ? {} : { hashCap }),
      ...(maxBytes === undefined ? {} : { maxBytes }),
    });
  }
  if (phase === "keys") {
    const stageId = readOptStageId(raw);
    const maxBytes = readOptCount(raw, "maxBytes");
    if (stageId === null || maxBytes === null) return undefined;
    return Object.freeze({
      phase: "keys",
      ...(stageId === undefined ? {} : { stageId }),
      line: raw["line"],
      ...(maxBytes === undefined ? {} : { maxBytes }),
    });
  }
  if (phase === "items") {
    const stageId = readOptStageId(raw);
    const seen = readStrList(raw["seen"]);
    const aliases = readStrMap(raw["aliases"]);
    const aliasHandles = readOptAliasHandles(raw, "aliasHandles");
    const localExtLinks = readOptLocalExtLinks(raw, "localExtLinks");
    const moreInputs = readOptBool(raw, "moreInputs");
    const maxBytes = readOptCount(raw, "maxBytes");
    const maxChanges = readOptCount(raw, "maxChanges");
    if (
      stageId === null ||
      !seen ||
      !aliases ||
      aliasHandles === null ||
      localExtLinks === null ||
      moreInputs === null ||
      maxBytes === null ||
      maxChanges === null
    )
      return undefined;
    return Object.freeze({
      phase: "items",
      ...(stageId === undefined ? {} : { stageId }),
      line: raw["line"],
      seen,
      aliases,
      ...(aliasHandles === undefined ? {} : { aliasHandles }),
      ...(localExtLinks === undefined ? {} : { localExtLinks }),
      ...(moreInputs === undefined ? {} : { moreInputs }),
      ...(maxBytes === undefined ? {} : { maxBytes }),
      ...(maxChanges === undefined ? {} : { maxChanges }),
    });
  }
  if (phase === "reduce") {
    const stageId = readOptStageId(raw);
    const nextOrder = raw["nextOrder"];
    const seen = readStrList(raw["seen"]);
    const aliases = readStrMap(raw["aliases"]);
    const aliasHandles = readOptAliasHandles(raw, "aliasHandles");
    const localExtLinks = readOptLocalExtLinks(raw, "localExtLinks");
    const items = readItemMetaMap(raw["items"]);
    const ownerPool = readOptStrList(raw, "ownerPool");
    const itemMeta = readOptCompactMetaList(raw, "itemMeta");
    const hashCap = readOptCount(raw, "hashCap");
    const moreInputs = readOptBool(raw, "moreInputs");
    const maxBytes = readOptCount(raw, "maxBytes");
    const maxChanges = readOptCount(raw, "maxChanges");
    const maxChangeBytes = readOptCount(raw, "maxChangeBytes");
    if (
      stageId === null ||
      hashCap === null ||
      moreInputs === null ||
      maxBytes === null ||
      maxChanges === null ||
      maxChangeBytes === null ||
      aliasHandles === null ||
      localExtLinks === null ||
      ownerPool === null ||
      itemMeta === null ||
      !isSafeCount(nextOrder) ||
      !seen ||
      !aliases ||
      !items
    )
      return undefined;
    return Object.freeze({
      phase: "reduce",
      ...(stageId === undefined ? {} : { stageId }),
      ...(hashCap === undefined ? {} : { hashCap }),
      line: raw["line"],
      nextOrder,
      seen,
      aliases,
      ...(aliasHandles === undefined ? {} : { aliasHandles }),
      ...(localExtLinks === undefined ? {} : { localExtLinks }),
      items,
      ...(ownerPool === undefined ? {} : { ownerPool }),
      ...(itemMeta === undefined ? {} : { itemMeta }),
      ...(moreInputs === undefined ? {} : { moreInputs }),
      ...(maxBytes === undefined ? {} : { maxBytes }),
      ...(maxChanges === undefined ? {} : { maxChanges }),
      ...(maxChangeBytes === undefined ? {} : { maxChangeBytes }),
    });
  }
  if (phase === "pull") {
    const stageId = raw["stageId"];
    const maxBytes = raw["maxBytes"];
    if (typeof stageId !== "string" || stageId.length === 0 || !isSafeCount(maxBytes))
      return undefined;
    return Object.freeze({ phase: "pull", stageId, line: raw["line"], maxBytes });
  }
  return undefined;
};
const readOptStrList = (raw: Readonly<Record<string, unknown>>, k: string) => {
  if (!Object.hasOwn(raw, k) || raw[k] === undefined) return undefined;
  return readStrList(raw[k]) ?? null;
};
const readOptCompactRefList = (raw: Readonly<Record<string, unknown>>, k: string) => {
  if (!Object.hasOwn(raw, k) || raw[k] === undefined) return undefined;
  const v = raw[k];
  if (!Array.isArray(v)) return null;
  const out: (readonly [string, string, number, number])[] = [];
  for (const e of v) {
    if (
      !Array.isArray(e) ||
      e.length !== 4 ||
      typeof e[0] !== "string" ||
      typeof e[1] !== "string" ||
      !isSafeHandle(e[2]) ||
      !isSafeCount(e[3])
    )
      return null;
    out.push(Object.freeze([e[0], e[1], e[2], e[3]] as const));
  }
  return Object.freeze(out);
};
const readOptCompactMetaList = (raw: Readonly<Record<string, unknown>>, k: string) => {
  if (!Object.hasOwn(raw, k) || raw[k] === undefined) return undefined;
  const v = raw[k];
  if (!Array.isArray(v)) return null;
  const out: (readonly [string, string, number, number, number, string, number])[] = [];
  for (const e of v) {
    if (
      !Array.isArray(e) ||
      e.length !== 7 ||
      typeof e[0] !== "string" ||
      typeof e[1] !== "string" ||
      !isSafeHandle(e[2]) ||
      !isSafeCount(e[3]) ||
      !isSafeCount(e[4]) ||
      typeof e[5] !== "string" ||
      !isSafeHandle(e[6])
    )
      return null;
    out.push(Object.freeze([e[0], e[1], e[2], e[3], e[4], e[5], e[6]] as const));
  }
  return Object.freeze(out);
};
const readKeysBody = (raw: unknown) => {
  if (!isRec(raw)) return undefined;
  const lines = raw["lines"];
  const hasVisible = raw["hasVisible"];
  const replayKeys = readStrList(raw["replayKeys"]);
  const aliasKeys = readStrList(raw["aliasKeys"]);
  const done = readOptBool(raw, "done");
  if (
    !isSafeCount(lines) ||
    typeof hasVisible !== "boolean" ||
    !replayKeys ||
    !aliasKeys ||
    done === null
  )
    return undefined;
  return Object.freeze({
    lines,
    hasVisible,
    replayKeys,
    aliasKeys,
    ...(done === undefined ? {} : { done }),
  });
};
const readPullChunks = (raw: unknown) => {
  if (!Array.isArray(raw)) return undefined;
  const out = [];
  for (const c of raw) {
    if (
      !isRec(c) ||
      !isSafeCount(c["index"]) ||
      typeof c["id"] !== "string" ||
      !isSafeCount(c["order"]) ||
      !isSafeCount(c["revision"]) ||
      (c["role"] !== "user" && c["role"] !== "assistant") ||
      typeof c["text"] !== "string" ||
      typeof c["complete"] !== "boolean"
    )
      return undefined;
    const anchorPrefix =
      Object.hasOwn(c, "anchorPrefix") && c["anchorPrefix"] !== undefined
        ? c["anchorPrefix"]
        : undefined;
    const anchorIdx = readOptHandle(c, "anchorIdx");
    const slot = readOptCount(c, "slot");
    if (
      (anchorPrefix !== undefined && typeof anchorPrefix !== "string") ||
      anchorIdx === null ||
      slot === null
    )
      return undefined;
    out.push(
      Object.freeze({
        index: c["index"],
        id: c["id"],
        ...(anchorPrefix === undefined ? {} : { anchorPrefix }),
        ...(anchorIdx === undefined ? {} : { anchorIdx }),
        ...(slot === undefined ? {} : { slot }),
        order: c["order"],
        revision: c["revision"],
        role: c["role"],
        text: c["text"],
        complete: c["complete"],
      }),
    );
  }
  return Object.freeze(out);
};
const readReducerOutput = (phase: HistoryReducerReq["phase"], out: unknown): unknown => {
  if (!isRec(out) || out["phase"] !== phase) return undefined;
  if (phase === "drop") {
    const dropped = out["dropped"];
    const confirmed =
      Object.hasOwn(out, "confirmed") && out["confirmed"] !== undefined
        ? readStrList(out["confirmed"])
        : undefined;
    if (
      !isSafeCount(dropped) ||
      (Object.hasOwn(out, "confirmed") && out["confirmed"] !== undefined && !confirmed)
    )
      return undefined;
    return Object.freeze({
      phase: "drop",
      dropped,
      ...(confirmed === undefined ? {} : { confirmed }),
    });
  }
  if (phase === "stage") {
    const hashedBytes = out["hashedBytes"];
    if (out["accepted"] !== true || !isSafeCount(hashedBytes)) return undefined;
    if (!Object.hasOwn(out, "keys") || out["keys"] === undefined)
      return Object.freeze({ phase: "stage", accepted: true, hashedBytes });
    const keys = readKeysBody(out["keys"]);
    if (!keys) return undefined;
    return Object.freeze({ phase: "stage", accepted: true, hashedBytes, keys });
  }
  if (phase === "keys") {
    const body = readKeysBody(out);
    return body ? Object.freeze({ phase: "keys", ...body }) : undefined;
  }
  if (phase === "items") {
    const itemKeys = readStrList(out["itemKeys"]);
    const itemPool = readOptStrList(out, "itemPool");
    const itemRefs = readOptCompactRefList(out, "itemRefs");
    const admittedLines = readOptCount(out, "admittedLines");
    const done = readOptBool(out, "done");
    if (
      !itemKeys ||
      itemPool === null ||
      itemRefs === null ||
      admittedLines === null ||
      done === null
    )
      return undefined;
    return Object.freeze({
      phase: "items",
      itemKeys,
      ...(itemPool === undefined ? {} : { itemPool }),
      ...(itemRefs === undefined ? {} : { itemRefs }),
      ...(admittedLines === undefined ? {} : { admittedLines }),
      ...(done === undefined ? {} : { done }),
    });
  }
  if (phase === "pull") {
    const done = out["done"];
    const chunks = readPullChunks(out["chunks"]);
    if (typeof done !== "boolean" || !chunks) return undefined;
    return Object.freeze({ phase: "pull", done, chunks });
  }
  if (out["done"] === false) {
    const hashedBytes = out["hashedBytes"];
    const seenDelta =
      Object.hasOwn(out, "seenDelta") && out["seenDelta"] !== undefined
        ? readStrList(out["seenDelta"])
        : undefined;
    const aliasDelta =
      Object.hasOwn(out, "aliasDelta") && out["aliasDelta"] !== undefined
        ? readStrMap(out["aliasDelta"])
        : undefined;
    const aliasDeltaCompact = readOptAliasDeltaCompact(out, "aliasDeltaCompact");
    const itemDelta =
      Object.hasOwn(out, "itemDelta") && out["itemDelta"] !== undefined
        ? readItemMetaMap(out["itemDelta"])
        : undefined;
    const deltaPool = readOptStrList(out, "deltaPool");
    const itemDeltaCompact = readOptCompactMetaList(out, "itemDeltaCompact");
    if (
      !isSafeCount(hashedBytes) ||
      aliasDeltaCompact === null ||
      deltaPool === null ||
      itemDeltaCompact === null ||
      (Object.hasOwn(out, "seenDelta") && out["seenDelta"] !== undefined && !seenDelta) ||
      (Object.hasOwn(out, "aliasDelta") && out["aliasDelta"] !== undefined && !aliasDelta) ||
      (Object.hasOwn(out, "itemDelta") && out["itemDelta"] !== undefined && !itemDelta)
    )
      return undefined;
    return Object.freeze({
      phase: "reduce",
      done: false,
      hashedBytes,
      ...(seenDelta === undefined ? {} : { seenDelta }),
      ...(aliasDelta === undefined ? {} : { aliasDelta }),
      ...(aliasDeltaCompact === undefined ? {} : { aliasDeltaCompact }),
      ...(itemDelta === undefined ? {} : { itemDelta }),
      ...(deltaPool === undefined ? {} : { deltaPool }),
      ...(itemDeltaCompact === undefined ? {} : { itemDeltaCompact }),
    });
  }
  const line = out["line"];
  const nextOrder = out["nextOrder"];
  const seenDelta = readStrList(out["seenDelta"]);
  const aliasDelta = readStrMap(out["aliasDelta"]);
  const aliasDeltaCompact = readOptAliasDeltaCompact(out, "aliasDeltaCompact");
  const itemDelta = readItemMetaMap(out["itemDelta"]);
  const deltaPool = readOptStrList(out, "deltaPool");
  const itemDeltaCompact = readOptCompactMetaList(out, "itemDeltaCompact");
  const changes = readConversationChanges(out["changes"]);
  const hasHashed = Object.hasOwn(out, "hashedBytes") && out["hashedBytes"] !== undefined;
  const hasCount = Object.hasOwn(out, "changeCount") && out["changeCount"] !== undefined;
  const hasChangeBytes = Object.hasOwn(out, "changeBytes") && out["changeBytes"] !== undefined;
  if (
    !isSafeCount(line) ||
    !isSafeCount(nextOrder) ||
    !seenDelta ||
    !aliasDelta ||
    aliasDeltaCompact === null ||
    !itemDelta ||
    deltaPool === null ||
    itemDeltaCompact === null ||
    !changes ||
    (hasHashed && !isSafeCount(out["hashedBytes"])) ||
    (hasCount && !isSafeCount(out["changeCount"])) ||
    (hasChangeBytes && !isSafeCount(out["changeBytes"]))
  )
    return undefined;
  return Object.freeze({
    phase: "reduce",
    ...(out["done"] === true ? { done: true } : {}),
    ...(typeof out["hashedBytes"] === "number" ? { hashedBytes: out["hashedBytes"] } : {}),
    line,
    nextOrder,
    seenDelta,
    aliasDelta,
    ...(aliasDeltaCompact === undefined ? {} : { aliasDeltaCompact }),
    itemDelta,
    ...(deltaPool === undefined ? {} : { deltaPool }),
    ...(itemDeltaCompact === undefined ? {} : { itemDeltaCompact }),
    changes,
    ...(typeof out["changeCount"] === "number" ? { changeCount: out["changeCount"] } : {}),
    ...(typeof out["changeBytes"] === "number" ? { changeBytes: out["changeBytes"] } : {}),
  });
};
const projectHistory = <C>(
  input: Pick<RuntimePlugin<RuntimeId, C>, "id" | "history">,
  session: SessionRef,
  a: Readonly<Record<string, unknown>>,
): unknown => {
  if (!input.history)
    throw new RuntimeError("HISTORY_UNSUPPORTED", `${input.id} has no runtime:history`);
  const ctx = a["context"];
  const { cwd } = readCwd("runtime:history", ctx);
  const transcript = a["transcript"];
  if (!isPhysical(cwd) || !session.trim() || typeof transcript !== "string")
    return badContext("runtime:history");
  if (!isRec(ctx) || !Object.hasOwn(ctx, "reducer") || ctx["reducer"] === undefined) {
    const out: unknown = input.history(Object.freeze({ session, cwd, transcript }));
    const items = readConversationItems(out);
    if (!items) throw new RuntimeError("INVALID_HISTORY", `${input.id} history items are invalid`);
    return items;
  }
  const reducer = readReducerInput(ctx["reducer"]);
  if (!reducer) return badContext("runtime:history");
  const out: unknown = input.history(Object.freeze({ session, cwd, transcript, reducer }));
  const checked = readReducerOutput(reducer.phase, out);
  if (!checked)
    throw new RuntimeError("INVALID_HISTORY", `${input.id} history reducer output is invalid`);
  return checked;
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
    if (pt === "runtime:history") return projectHistory(input, session, a);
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
      const path =
        "context" in a
          ? input.transcriptPath?.(profile, session, ws, readCwd(pt, a["context"]))
          : input.transcriptPath?.(profile, session, ws);
      return { path: path ?? null };
    }
    const afterMs = Number(a["afterMs"]);
    if (!Number.isFinite(afterMs))
      throw new RuntimeError("INVALID_INPUT", "afterMs must be a finite number");
    const tr = typeof a["transcript"] === "string" ? a["transcript"] : undefined;
    if (!("context" in a)) return input.since?.(profile, session, ws, afterMs, tr) ?? null;
    const context = readSinceContext(a["context"], afterMs);
    return input.since?.(profile, session, ws, afterMs, tr, context) ?? null;
  };
  return Object.freeze({ ...input, admitCfg, dispatch });
}

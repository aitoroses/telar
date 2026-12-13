import { readSeatRef, validateStandard } from "./runner.js";
import type { RunnerOptionValidation, RunnerSeatRef } from "./runner.js";
import type { RuntimeResumeCommand, SessionRef } from "./runtime.js";
import type { StandardSchema } from "./standard-schema.js";
import { readConversationBinding, type ConversationBinding } from "./conversation.js";

export type SurfaceId = `${string}/surface/${string}/${number}`;
interface SurfaceCaseItem {
  readonly kind: "yourTurn" | "stuck" | "held";
  readonly case?: string | undefined;
  readonly instance?: string | undefined;
  readonly state?: string | undefined;
  readonly title?: string | undefined;
  readonly roles: readonly string[];
  readonly question?: string | undefined;
  readonly surface?: string | undefined;
}
interface SurfaceAskItem {
  readonly kind: "ask";
  readonly instance: string;
  readonly id: string;
  readonly seat: string;
  readonly roles: readonly string[];
  readonly question: string;
  readonly askedAtMs: number;
  readonly cases?: readonly string[] | undefined;
}
export type SurfaceInboxItem = SurfaceCaseItem | SurfaceAskItem;
export interface SurfaceAttachSpec {
  readonly mode: "inherited-tty";
  readonly command: RuntimeResumeCommand;
}
export type SurfaceMode = "inherited-tty" | "conversation";
export interface SurfaceFocusSpec {
  readonly mode: "conversation";
}
type SurfPt = "surface:inbox" | "surface:attach";
type Rec = Readonly<Record<string, unknown>>;
type Erased = "id" | "mode" | "admitCfg" | "dispatch";
export type AnySurface =
  | Pick<SurfacePlugin<SurfaceId, unknown>, Erased>
  | Pick<ConversationSurfacePlugin<SurfaceId, unknown>, Erased>;
interface SurfaceCommon<Id extends SurfaceId, C> {
  readonly id: Id;
  readonly cfg: StandardSchema<C>;
  readonly inbox: (i: { readonly cfg: C; readonly status: unknown }) => readonly SurfaceInboxItem[];
  readonly notify?: (i: {
    readonly cfg: C;
    readonly seat: RunnerSeatRef;
    readonly text: string;
  }) => void;
  readonly admitCfg: (raw: unknown) => RunnerOptionValidation<C>;
  readonly dispatch: (point: SurfPt, args: unknown) => unknown;
}
export interface SurfacePlugin<Id extends SurfaceId = SurfaceId, C = Rec> extends SurfaceCommon<
  Id,
  C
> {
  readonly mode: "inherited-tty";
  readonly attach: (i: {
    readonly cfg: C;
    readonly seat: RunnerSeatRef;
    readonly session: SessionRef;
    readonly workspace: string;
    readonly resumeCmd: RuntimeResumeCommand;
  }) => SurfaceAttachSpec;
}
export interface ConversationSurfacePlugin<
  Id extends SurfaceId = SurfaceId,
  C = Rec,
> extends SurfaceCommon<Id, C> {
  readonly mode: "conversation";
  readonly conversation: 1;
  readonly attach: (i: {
    readonly cfg: C;
    readonly seat: Pick<RunnerSeatRef, "installation" | "seat" | "role">;
    readonly binding: ConversationBinding;
  }) => SurfaceFocusSpec;
}
export class SurfaceError extends Error {
  override readonly name = "SurfaceError";
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}
export const isValidSurfaceId = (id: string): boolean =>
  /^[a-z][a-z0-9.-]*\/surface\/[a-z][a-z0-9-]*\/[1-9][0-9]*$/.test(id);
const isRec = (v: unknown): v is Rec => typeof v === "object" && v !== null && !Array.isArray(v);
const isStr = (v: unknown): v is string => typeof v === "string";
const str = (o: Rec, k: string) => (isStr(o[k]) && o[k].length > 0 ? o[k] : undefined);

const attachTerminal = <C>(input: TerminalSurfaceInput<SurfaceId, C>, cfg: C, a: Rec) => {
  const [session, rc, ws] = [str(a, "session"), a["resumeCmd"], str(a, "workspace") ?? ""];
  const ex = isRec(rc) ? str(rc, "executable") : undefined;
  if (!session || !isRec(rc) || !ex) throw new SurfaceError("INVALID_INPUT", "bad attach");
  const env = isRec(rc["env"])
    ? Object.fromEntries(
        Object.entries(rc["env"]).filter((e): e is [string, string] => isStr(e[1])),
      )
    : undefined;
  const resumeCmd: RuntimeResumeCommand = {
    executable: ex,
    args: Array.isArray(rc["args"]) ? rc["args"].filter(isStr) : undefined,
    env,
    cwd: str(rc, "cwd"),
  };
  return input.attach({ cfg, seat: readSeatRef(a["seat"]), session, workspace: ws, resumeCmd });
};
const readSeat = (s: unknown) => {
  if (!isRec(s) || Object.keys(s).length !== 3) return undefined;
  const [installation, seat, role] = [str(s, "installation"), str(s, "seat"), str(s, "role")];
  return installation && seat && role ? Object.freeze({ installation, seat, role }) : undefined;
};
const CONVERSATION_ARGS = new Set(["surface", "cfg", "seat", "binding"]);
const attachConversation = <C>(
  input: ConversationSurfaceInput<SurfaceId, C>,
  cfg: C,
  a: Rec,
): SurfaceFocusSpec => {
  const seat = readSeat(a["seat"]);
  const b = readConversationBinding(a["binding"]);
  if (Object.keys(a).some((k) => !CONVERSATION_ARGS.has(k)) || !seat || !b)
    throw new SurfaceError("INVALID_INPUT", "conversation attach takes cfg, seat and binding");
  if (b.surface !== input.id || b.seat !== seat.seat || b.instance !== seat.installation)
    throw new SurfaceError("INVALID_INPUT", "the binding names another surface, seat or instance");
  const res: unknown = input.attach(Object.freeze({ cfg, seat, binding: b }));
  if (!isRec(res) || res["mode"] !== "conversation" || Object.keys(res).length !== 1)
    throw new SurfaceError(
      "INVALID_SURFACE",
      `${input.id} attach must return { mode: "conversation" }`,
    );
  return { mode: "conversation" };
};

export const routeSurface = (s: AnySurface, point: SurfPt, args: unknown): unknown => {
  const mode: unknown = s.mode;
  if (point === "surface:attach" && mode !== "conversation" && isRec(args) && "binding" in args)
    throw new SurfaceError("INVALID_INPUT", `${s.id} is not a conversation surface`);
  return s.dispatch(point, args);
};

type TerminalSurfaceInput<Id extends SurfaceId, C> = Omit<
  SurfacePlugin<Id, C>,
  "mode" | "admitCfg" | "dispatch"
> & { readonly mode?: "inherited-tty" };
type ConversationSurfaceInput<Id extends SurfaceId, C> = Omit<
  ConversationSurfacePlugin<Id, C>,
  "admitCfg" | "dispatch"
>;

export function defineSurface<const Id extends SurfaceId, C>(
  input: ConversationSurfaceInput<Id, C>,
): ConversationSurfacePlugin<Id, C>;
export function defineSurface<const Id extends SurfaceId, C>(
  input: TerminalSurfaceInput<Id, C>,
): SurfacePlugin<Id, C>;
export function defineSurface<C>(
  input: TerminalSurfaceInput<SurfaceId, C> | ConversationSurfaceInput<SurfaceId, C>,
): SurfacePlugin<SurfaceId, C> | ConversationSurfacePlugin<SurfaceId, C> {
  if (!isValidSurfaceId(input.id)) throw new SurfaceError("INVALID_SURFACE", `invalid ${input.id}`);
  const [mode, version]: unknown[] = [input.mode, "conversation" in input && input.conversation];
  const conversation = mode === "conversation" && version === 1;
  if (!conversation && ((mode !== undefined && mode !== "inherited-tty") || version !== false))
    throw new SurfaceError("INVALID_SURFACE", `${input.id} declares an unsupported mode`);
  const admitCfg = (raw: unknown): RunnerOptionValidation<C> => {
    const res = validateStandard(input.cfg, raw === undefined ? {} : raw);
    if (res.ok === "async") throw new SurfaceError("INVALID_SURFACE", `${input.id} cfg async`);
    return res;
  };
  const dispatch = (pt: SurfPt, a: unknown): unknown => {
    if (!isRec(a)) throw new SurfaceError("INVALID_INPUT", `${pt} needs args`);
    const c = admitCfg(a["cfg"]);
    if (!c.ok) throw new SurfaceError("INVALID_SURFACE", c.issues[0]?.message ?? "invalid cfg");
    if (pt === "surface:inbox") return input.inbox({ cfg: c.value, status: a["status"] });
    return input.mode === "conversation"
      ? attachConversation(input, c.value, a)
      : attachTerminal(input, c.value, a);
  };
  return input.mode === "conversation"
    ? Object.freeze({ ...input, mode: "conversation", admitCfg, dispatch })
    : Object.freeze({ ...input, mode: "inherited-tty", admitCfg, dispatch });
}

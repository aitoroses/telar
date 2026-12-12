import { readSeatRef, validateStandard } from "./runner.js";
import type { RunnerOptionValidation, RunnerSeatRef } from "./runner.js";
import type { RuntimeResumeCommand, SessionRef } from "./runtime.js";
import type { StandardSchema } from "./standard-schema.js";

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
type SurfPt = "surface:inbox" | "surface:attach";
type Rec = Readonly<Record<string, unknown>>;
export type AnySurface = Pick<SurfacePlugin<SurfaceId, unknown>, "id" | "admitCfg" | "dispatch">;
export interface SurfacePlugin<Id extends SurfaceId = SurfaceId, C = Rec> {
  readonly id: Id;
  readonly cfg: StandardSchema<C>;
  readonly inbox: (i: { readonly cfg: C; readonly status: unknown }) => readonly SurfaceInboxItem[];
  readonly attach: (i: {
    readonly cfg: C;
    readonly seat: RunnerSeatRef;
    readonly session: SessionRef;
    readonly workspace: string;
    readonly resumeCmd: RuntimeResumeCommand;
  }) => SurfaceAttachSpec;
  readonly notify?: (i: {
    readonly cfg: C;
    readonly seat: RunnerSeatRef;
    readonly text: string;
  }) => void;
  readonly admitCfg: (raw: unknown) => RunnerOptionValidation<C>;
  readonly dispatch: (point: SurfPt, args: unknown) => unknown;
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

export function defineSurface<const Id extends SurfaceId, C>(
  input: Omit<SurfacePlugin<Id, C>, "admitCfg" | "dispatch">,
): SurfacePlugin<Id, C> {
  if (!isValidSurfaceId(input.id)) throw new SurfaceError("INVALID_SURFACE", `invalid ${input.id}`);
  const admitCfg = (raw: unknown): RunnerOptionValidation<C> => {
    const res = validateStandard(input.cfg, raw === undefined ? {} : raw);
    if (res.ok === "async") throw new SurfaceError("INVALID_SURFACE", `${input.id} cfg async`);
    return res;
  };
  const dispatch: SurfacePlugin<Id, C>["dispatch"] = (pt, a) => {
    if (!isRec(a)) throw new SurfaceError("INVALID_INPUT", `${pt} needs args`);
    const c = admitCfg(a["cfg"]);
    if (!c.ok) throw new SurfaceError("INVALID_SURFACE", c.issues[0]?.message ?? "invalid cfg");
    if (pt === "surface:inbox") return input.inbox({ cfg: c.value, status: a["status"] });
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
    return input.attach({
      cfg: c.value,
      seat: readSeatRef(a["seat"]),
      session,
      workspace: ws,
      resumeCmd,
    });
  };
  return Object.freeze({ ...input, admitCfg, dispatch });
}

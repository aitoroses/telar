import type { StandardSchema } from "../standard-schema.js";
import { defineSurface, type SurfaceInboxItem, type SurfacePlugin } from "../surface.js";

export const TERMINAL_SURFACE_ID = "telar.std/surface/terminal/1";
export type TerminalSurfaceCfg = Readonly<Record<string, never>>;
type Rec = Readonly<Record<string, unknown>>;
const isRec = (v: unknown): v is Rec => typeof v === "object" && v !== null && !Array.isArray(v);
const isStr = (v: unknown): v is string => typeof v === "string";
const str = (o: Rec, k: string) => (isStr(o[k]) && o[k].length > 0 ? o[k] : undefined);
const arr = (v: unknown) => (Array.isArray(v) ? v.filter(isRec) : []);

const cfgSchema: StandardSchema<TerminalSurfaceCfg> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate(raw) {
      if (!isRec(raw)) return { issues: [{ path: [], message: "object" }] };
      const k = Object.keys(raw)[0];
      return k ? { issues: [{ path: [k], message: `unknown ${k}` }] } : { value: {} };
    },
  },
};

const toItem = (kind: "yourTurn" | "stuck" | "held", r: Rec, inst?: string): SurfaceInboxItem => ({
  kind,
  case: str(r, "case"),
  instance: inst ?? str(r, "instance"),
  state: str(r, "state"),
  title: str(r, "title"),
  question: str(r, "question"),
  surface: str(r, "surface"),
  roles: Array.isArray(r["roles"]) ? r["roles"].filter(isStr) : [str(r, "role")].filter(isStr),
});

const toAsk = (r: Rec, instance: string): SurfaceInboxItem => ({
  kind: "ask",
  instance,
  id: str(r, "id") ?? "",
  seat: str(r, "seat") ?? "",
  roles: [str(r, "role")].filter(isStr),
  question: str(r, "question") ?? "",
  askedAtMs: typeof r["askedAtMs"] === "number" ? r["askedAtMs"] : Number.NaN,
  ...(Array.isArray(r["cases"]) ? { cases: r["cases"].filter(isStr) } : {}),
});

export const terminalSurface: SurfacePlugin<typeof TERMINAL_SURFACE_ID, TerminalSurfaceCfg> =
  defineSurface({
    id: TERMINAL_SURFACE_ID,
    cfg: cfgSchema,
    inbox: ({ status }) =>
      isRec(status)
        ? [
            ...arr(status["yourTurn"]).map((r) => toItem("yourTurn", r)),
            ...arr(status["stuck"]).map((r) => toItem("stuck", r)),
            ...arr(status["instances"]).flatMap((i) =>
              arr(i["heldSeats"]).map((h) => toItem("held", h, str(i, "name"))),
            ),
            ...arr(status["instances"]).flatMap((i) =>
              arr(i["inbox"]).map((q) => toAsk(q, str(i, "name") ?? "")),
            ),
          ]
        : [],
    attach: ({ workspace, resumeCmd }) => ({
      mode: "inherited-tty",
      command: { ...resumeCmd, cwd: resumeCmd.cwd ?? workspace },
    }),
  });

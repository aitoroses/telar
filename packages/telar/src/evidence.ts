import { formatIsoUtc, isCanonicalIsoUtc, parseIsoUtc } from "./iso.js";

export interface EvidenceRef {
  readonly kind: string;
  readonly id?: string | undefined;
  readonly url?: string | undefined;
}
export interface Readings {
  readonly "tokens.input"?: number | undefined;
  readonly "tokens.output"?: number | undefined;
  readonly "tokens.cacheRead"?: number | undefined;
  readonly "tokens.cacheWrite"?: number | undefined;
  readonly "tokens.cacheWrite1h"?: number | undefined;
  readonly usd?: number | undefined;
  readonly [key: string]: number | undefined;
}
export interface Evidence {
  readonly at?: string | undefined;
  readonly refs?: readonly EvidenceRef[] | undefined;
  readonly status?: number | undefined;
  readonly durationMs?: number | undefined;
  readonly readings?: Readings | undefined;
}
export type WorkEvidence = Omit<Evidence, "at" | "durationMs"> & {
  readonly readingsScope?: "turn" | undefined;
};

const EV_KEYS: ReadonlySet<string> = new Set(["at", "refs", "status", "durationMs", "readings"]);
const REF_KEYS: ReadonlySet<string> = new Set(["kind", "id", "url"]);
const isRec = (v: unknown): v is Readonly<Record<string, unknown>> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const nonEmpty = (v: unknown): boolean => typeof v === "string" && v.length > 0;
const isIntIn = (v: unknown, min: number, max: number): boolean =>
  typeof v === "number" && Number.isInteger(v) && v >= min && v <= max;

export function evidenceProblems(raw: unknown): string[] {
  if (!isRec(raw)) return ["evidence must be an object"];
  const out: string[] = [];
  for (const k of Object.keys(raw))
    if (!EV_KEYS.has(k)) out.push(`unknown evidence key ${JSON.stringify(k)}`);
  const { at, refs, status, durationMs, readings } = raw;
  if (at !== undefined) checkAt(at, out);
  if (refs !== undefined) checkRefs(refs, out);
  if (status !== undefined && !isIntIn(status, 100, 599))
    out.push(`status ${JSON.stringify(status)} is not an HTTP status`);
  if (durationMs !== undefined && !isIntIn(durationMs, 0, Number.MAX_SAFE_INTEGER))
    out.push(`durationMs ${JSON.stringify(durationMs)} is not a non-negative integer`);
  if (readings !== undefined) checkReadings(readings, out);
  return out;
}

export function workEvidenceProblems(raw: unknown): string[] {
  if (!isRec(raw)) return ["evidence must be an object"];
  const out: string[] = [];
  for (const f of ["at", "durationMs"] as const)
    if (raw[f] !== undefined)
      out.push(
        `work evidence must not carry ${f} (work time is startedAt/endedAt; the host measures actions)`,
      );
  const { readingsScope, ...rest } = raw;
  if (readingsScope !== undefined) {
    if (readingsScope !== "turn")
      out.push(`readingsScope ${JSON.stringify(readingsScope)} must be "turn"`);
    const readings = rest["readings"];
    if (!isRec(readings) || Object.keys(readings).length === 0)
      out.push("readingsScope needs readings");
  }
  return out.concat(evidenceProblems(rest));
}

function checkAt(at: unknown, out: string[]): void {
  if (typeof at !== "string")
    return void out.push("at must be canonical UTC (YYYY-MM-DDTHH:MM:SS.sssZ)");
  if (!isCanonicalIsoUtc(at)) {
    const p = parseIsoUtc(at);
    const ex = p !== undefined ? `, e.g. ${JSON.stringify(formatIsoUtc(p))}` : "";
    out.push(`at ${JSON.stringify(at)} is not canonical UTC (use YYYY-MM-DDTHH:MM:SS.sssZ${ex})`);
  }
}

function checkRefs(refs: unknown, out: string[]): void {
  if (!Array.isArray(refs)) return void out.push("refs must be an array");
  for (const ref of refs) {
    if (!isRec(ref)) {
      out.push("a ref must be an object");
      continue;
    }
    for (const k of Object.keys(ref))
      if (!REF_KEYS.has(k)) out.push(`unknown ref key ${JSON.stringify(k)}`);
    if (!nonEmpty(ref["kind"])) out.push("a ref needs a non-empty kind");
    for (const f of ["id", "url"] as const)
      if (ref[f] !== undefined && !nonEmpty(ref[f]))
        out.push(`ref.${f} must be a non-empty string`);
  }
}

function checkReadings(readings: unknown, out: string[]): void {
  if (!isRec(readings)) return void out.push("readings must be an object");
  for (const [k, v] of Object.entries(readings)) {
    if (!k) out.push("reading key must be non-empty");
    if (k === "durationMs")
      out.push("readings must not carry durationMs; use evidence.durationMs (observers)");
    if (typeof v !== "number" || !Number.isFinite(v))
      out.push(`reading ${JSON.stringify(k)} is not a finite number`);
  }
}

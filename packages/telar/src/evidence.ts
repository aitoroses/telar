import { formatIsoUtc, isCanonicalIsoUtc, parseIsoUtc } from "./iso.js";

/** One pointer attached to world evidence (ref kinds follow W70). */
export interface EvidenceRef {
  readonly kind: string;
  readonly id?: string | undefined;
  readonly url?: string | undefined;
}

/** Named numeric readings vocabulary shared across observers, actions, and runner work. */
export interface Readings {
  readonly "tokens.input"?: number | undefined;
  readonly "tokens.output"?: number | undefined;
  readonly "tokens.cacheRead"?: number | undefined;
  readonly "tokens.cacheWrite"?: number | undefined;
  readonly usd?: number | undefined;
  readonly [key: string]: number | undefined;
}

/** Shared evidence for every world call (`check-observed`, `action-completed`, `work-recorded`). */
export interface Evidence {
  readonly at?: string | undefined;
  readonly refs?: readonly EvidenceRef[] | undefined;
  readonly status?: number | undefined;
  readonly durationMs?: number | undefined;
  readonly readings?: Readings | undefined;
}

const EVIDENCE_KEYS: ReadonlySet<string> = new Set([
  "at",
  "refs",
  "status",
  "durationMs",
  "readings",
]);
const REF_KEYS: ReadonlySet<string> = new Set(["kind", "id", "url"]);
const isRec = (value: unknown): value is Readonly<Record<string, unknown>> =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const isNonEmpty = (value: unknown): boolean => typeof value === "string" && value.length > 0;

/** Validates an `Evidence` object against the trail schema rules. */
export function evidenceProblems(raw: unknown): string[] {
  if (!isRec(raw)) return ["evidence must be an object"];
  const out: string[] = [];
  for (const key of Object.keys(raw)) {
    if (!EVIDENCE_KEYS.has(key)) out.push(`unknown evidence key ${JSON.stringify(key)}`);
  }
  const { at, refs, status, durationMs, readings } = raw;
  if (at !== undefined) checkAt(at, out);
  if (refs !== undefined) checkRefs(refs, out);
  if (
    status !== undefined &&
    (typeof status !== "number" || !Number.isInteger(status) || status < 100 || status > 599)
  ) {
    out.push(`status ${JSON.stringify(status)} is not an HTTP status`);
  }
  if (
    durationMs !== undefined &&
    (typeof durationMs !== "number" || !Number.isInteger(durationMs) || durationMs < 0)
  ) {
    out.push(`durationMs ${JSON.stringify(durationMs)} is not a non-negative integer`);
  }
  if (readings !== undefined) checkReadings(readings, out);
  return out;
}

function checkAt(at: unknown, out: string[]): void {
  if (typeof at !== "string") {
    out.push("at must be a canonical UTC string (YYYY-MM-DDTHH:MM:SS.sssZ)");
  } else if (!isCanonicalIsoUtc(at)) {
    const parsed = parseIsoUtc(at);
    const ex = parsed !== undefined ? `, e.g. ${JSON.stringify(formatIsoUtc(parsed))}` : "";
    out.push(
      `at ${JSON.stringify(at)} is not canonical UTC (use canonical UTC format YYYY-MM-DDTHH:MM:SS.sssZ${ex})`,
    );
  }
}

function checkRefs(refs: unknown, out: string[]): void {
  if (!Array.isArray(refs)) {
    out.push("refs must be an array");
    return;
  }
  for (const ref of refs) {
    if (!isRec(ref)) {
      out.push("a ref must be an object");
      continue;
    }
    for (const key of Object.keys(ref)) {
      if (!REF_KEYS.has(key)) out.push(`unknown ref key ${JSON.stringify(key)}`);
    }
    if (!isNonEmpty(ref["kind"])) out.push("a ref needs a non-empty kind");
    if (ref["id"] !== undefined && !isNonEmpty(ref["id"]))
      out.push("ref.id must be a non-empty string");
    if (ref["url"] !== undefined && !isNonEmpty(ref["url"]))
      out.push("ref.url must be a non-empty string");
  }
}

function checkReadings(readings: unknown, out: string[]): void {
  if (!isRec(readings)) {
    out.push("readings must be an object");
    return;
  }
  for (const [name, value] of Object.entries(readings)) {
    if (name.length === 0) out.push("reading key must be non-empty");
    if (typeof value !== "number" || !Number.isFinite(value)) {
      out.push(`reading ${JSON.stringify(name)} is not a finite number`);
    }
  }
}

import type { Evidence, EvidenceRef } from "../evidence.js";
import { defineObserver, ObserverError, type Observed, type Observer } from "../observer.js";
import type { StandardSchema, StandardSchemaIssue } from "../standard-schema.js";

/** Terminal phases of a remote case that count as done for `instanceCaseObserver`. */
export type InstanceCaseDonePhase = "closed" | "cancelled";

/** Parameters for `telar.std/observe/instance-case/1`. Any field may also be supplied by check `args`. */
export interface InstanceCaseParams {
  readonly instance?: string;
  readonly case?: string;
  readonly donePhases?: readonly InstanceCaseDonePhase[];
  readonly failStates?: readonly string[];
}

export const INSTANCE_CASE_OBSERVER_ID = "telar.std/observe/instance-case/1";

const DEFAULT_DONE_PHASES: readonly InstanceCaseDonePhase[] = ["closed", "cancelled"];
const PARAM_KEYS: ReadonlySet<string> = new Set(["instance", "case", "donePhases", "failStates"]);

type Issues = readonly StandardSchemaIssue[];
type Parsed<T> = { readonly value: T } | { readonly issues: Issues };

const isRec = (value: unknown): value is Readonly<Record<string, unknown>> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

function isValidInstanceName(raw: unknown): raw is string {
  if (
    typeof raw !== "string" ||
    raw.length === 0 ||
    raw.trim() !== raw ||
    raw === "." ||
    raw === ".." ||
    raw.includes("/") ||
    raw.includes("\\") ||
    raw.includes("..")
  ) {
    return false;
  }
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return false;
  }
  return true;
}

const isDonePhase = (value: unknown): value is InstanceCaseDonePhase =>
  value === "closed" || value === "cancelled";

function parseDonePhases(
  raw: unknown,
  path: readonly string[],
): Parsed<readonly InstanceCaseDonePhase[]> {
  if (!Array.isArray(raw) || raw.length === 0) {
    return {
      issues: [
        { path, message: 'donePhases must be a non-empty array of "closed" or "cancelled"' },
      ],
    };
  }
  const out: InstanceCaseDonePhase[] = [];
  for (let i = 0; i < raw.length; i += 1) {
    const item: unknown = raw[i];
    if (!isDonePhase(item)) {
      return {
        issues: [{ path: [...path, String(i)], message: 'expected "closed" or "cancelled"' }],
      };
    }
    out.push(item);
  }
  return { value: out };
}

function parseFailStates(raw: unknown, path: readonly string[]): Parsed<readonly string[]> {
  if (!Array.isArray(raw)) {
    return { issues: [{ path, message: "failStates must be an array of non-empty strings" }] };
  }
  const out: string[] = [];
  for (let i = 0; i < raw.length; i += 1) {
    const item: unknown = raw[i];
    if (typeof item !== "string" || item.length === 0) {
      return {
        issues: [{ path: [...path, String(i)], message: "failStates entries must be non-empty" }],
      };
    }
    out.push(item);
  }
  return { value: out };
}

function parseParams(raw: unknown): Parsed<InstanceCaseParams> {
  if (!isRec(raw)) return { issues: [{ path: [], message: "params must be an object" }] };
  for (const key of Object.keys(raw)) {
    if (!PARAM_KEYS.has(key)) {
      return { issues: [{ path: [key], message: `unknown param ${JSON.stringify(key)}` }] };
    }
  }
  const instance = raw["instance"];
  if (instance !== undefined && !isValidInstanceName(instance)) {
    return {
      issues: [
        {
          path: ["instance"],
          message: "instance must be a non-empty instance name without path separators or '..'",
        },
      ],
    };
  }
  const caseId = raw["case"];
  if (caseId !== undefined && (typeof caseId !== "string" || caseId.length === 0)) {
    return { issues: [{ path: ["case"], message: "case must be a non-empty string" }] };
  }
  let donePhases: readonly InstanceCaseDonePhase[] | undefined;
  if (raw["donePhases"] !== undefined) {
    const parsed = parseDonePhases(raw["donePhases"], ["donePhases"]);
    if ("issues" in parsed) return parsed;
    donePhases = parsed.value;
  }
  let failStates: readonly string[] | undefined;
  if (raw["failStates"] !== undefined) {
    const parsed = parseFailStates(raw["failStates"], ["failStates"]);
    if ("issues" in parsed) return parsed;
    failStates = parsed.value;
  }
  return {
    value: {
      ...(instance !== undefined ? { instance } : {}),
      ...(caseId !== undefined ? { case: caseId } : {}),
      ...(donePhases !== undefined ? { donePhases } : {}),
      ...(failStates !== undefined ? { failStates } : {}),
    },
  };
}

const params: StandardSchema<InstanceCaseParams> = {
  "~standard": { version: 1, vendor: "telar.std", validate: parseParams },
};

function resolveTarget(
  p: InstanceCaseParams,
  args: Readonly<Record<string, unknown>>,
): {
  readonly instance: string;
  readonly caseId: string;
  readonly donePhases: readonly InstanceCaseDonePhase[];
  readonly failStates: readonly string[];
} {
  const instance = p.instance ?? args["instance"];
  if (!isValidInstanceName(instance)) {
    throw new ObserverError(
      "INVALID_OBSERVER_PARAMS",
      'missing or invalid string "instance" for instance-case observer',
    );
  }
  const caseId = p.case ?? args["case"];
  if (typeof caseId !== "string" || caseId.length === 0) {
    throw new ObserverError(
      "INVALID_OBSERVER_PARAMS",
      'missing non-empty string "case" for instance-case observer',
    );
  }
  let donePhases = p.donePhases;
  if (donePhases === undefined && args["donePhases"] !== undefined) {
    const parsed = parseDonePhases(args["donePhases"], ["donePhases"]);
    if ("issues" in parsed) {
      throw new ObserverError(
        "INVALID_OBSERVER_PARAMS",
        parsed.issues[0]?.message ?? "invalid donePhases",
      );
    }
    donePhases = parsed.value;
  }
  let failStates = p.failStates;
  if (failStates === undefined && args["failStates"] !== undefined) {
    const parsed = parseFailStates(args["failStates"], ["failStates"]);
    if ("issues" in parsed) {
      throw new ObserverError(
        "INVALID_OBSERVER_PARAMS",
        parsed.issues[0]?.message ?? "invalid failStates",
      );
    }
    failStates = parsed.value;
  }
  return {
    instance,
    caseId,
    donePhases: donePhases ?? DEFAULT_DONE_PHASES,
    failStates: failStates ?? [],
  };
}

function caseEvidence(
  instance: string,
  caseId: string,
  phase: "open" | "closed" | "cancelled" | undefined,
  state: string | undefined,
): Evidence {
  const refs: EvidenceRef[] = [{ kind: "instance-case", id: `${instance}/${caseId}` }];
  if (phase !== undefined) refs.push({ kind: "case-phase", id: phase });
  if (state !== undefined) refs.push({ kind: "case-state", id: state });
  return { refs };
}

/**
 * std's cross-instance case observer, written on the public SDK over `powers.read.instanceCase`.
 * Observes a case's phase and state in another registered telar instance without reading case data.
 */
export const instanceCaseObserver: Observer<typeof INSTANCE_CASE_OBSERVER_ID, InstanceCaseParams> =
  defineObserver({
    id: INSTANCE_CASE_OBSERVER_ID,
    params,
    observe: ({ args, params: p }, powers): Observed => {
      const { instance, caseId, donePhases, failStates } = resolveTarget(p, args);
      const status = powers.read.instanceCase(instance, caseId);
      if (!status.exists) return { ok: null };
      if (status.phase !== undefined && (donePhases as readonly string[]).includes(status.phase)) {
        return { ok: true, evidence: caseEvidence(instance, caseId, status.phase, status.state) };
      }
      if (
        status.phase === "open" &&
        status.state !== undefined &&
        failStates.includes(status.state)
      ) {
        return { ok: false, evidence: caseEvidence(instance, caseId, status.phase, status.state) };
      }
      return { ok: null };
    },
  });

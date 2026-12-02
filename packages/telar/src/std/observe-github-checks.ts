import { parseIsoUtc } from "../iso.js";
import {
  ObserverError,
  defineObserver,
  type Evidence,
  type EvidenceRef,
  type Observed,
  type Observer,
} from "../observer.js";
import type { WorldPowers } from "../powers.js";
import type { StandardSchema } from "../standard-schema.js";
import {
  getGithubJsonObject,
  isRec,
  jsonId,
  nonEmpty,
  parseGithubRepoEntry,
  parseGithubRepoParams,
  resolveGithubCommitTarget,
  type GithubRepoEntry,
  type Parsed,
} from "./github-api.js";

/** One GitHub repo check-runs configuration. */
export interface GithubChecksEntry extends GithubRepoEntry {
  readonly required: readonly string[];
  readonly after?: string;
}

/** Direct GitHub repo config or a table keyed by the check's `repo`. */
export type GithubChecksParams =
  | GithubChecksEntry
  | {
      readonly byRepo: Readonly<Record<string, GithubChecksEntry>>;
      readonly repo?: string;
      readonly head?: string;
      readonly after?: string;
      readonly apiScheme?: "http" | "https";
      readonly apiAuthority?: string;
    };

export const GITHUB_CHECKS_OBSERVER_ID = "telar.std/observe/github-checks/1";

type CheckState = "green" | "pending" | "failed";

interface RunDetail {
  readonly name: string;
  readonly runId?: string;
  readonly url?: string;
  readonly startedAtMs?: number;
  readonly completedAtMs?: number;
  readonly updatedAtMs?: number;
}

const ISO_TS_RE =
  /^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.(\d{1,9}))?(Z|([+-])(\d{2}):(\d{2}))$/;

function parseIsoMs(value: unknown): number | undefined {
  if (typeof value !== "string") return undefined;
  const direct = parseIsoUtc(value);
  if (direct !== undefined) return direct;
  const m = ISO_TS_RE.exec(value);
  if (m === null) return undefined;
  const base = m[1];
  const frac = m[2];
  const tz = m[3];
  if (base === undefined || tz === undefined) return undefined;
  const normalized =
    frac === undefined ? `${base}Z` : `${base}.${frac.slice(0, 3).padEnd(3, "0")}Z`;
  const utcBaseMs = parseIsoUtc(normalized);
  if (utcBaseMs === undefined) return undefined;
  if (tz === "Z") return utcBaseMs;
  const sign = m[4];
  const offH = Number(m[5]);
  const offM = Number(m[6]);
  if (offH > 23 || offM > 59) return undefined;
  const offsetMs = (offH * 60 + offM) * 60_000;
  return sign === "+" ? utcBaseMs - offsetMs : utcBaseMs + offsetMs;
}

function parseAfter(
  raw: Readonly<Record<string, unknown>>,
  path: readonly string[],
): Parsed<{ readonly after?: string }> {
  const value = raw["after"];
  if (value === undefined) return { value: {} };
  if (typeof value !== "string") {
    return { issues: [{ path: [...path, "after"], message: "after must be a string" }] };
  }
  if (value.length > 0 && parseIsoMs(value) === undefined) {
    return {
      issues: [
        {
          path: [...path, "after"],
          message: "after must be an ISO-8601 timestamp with explicit timezone (Z or ±HH:MM)",
        },
      ],
    };
  }
  return { value: { after: value } };
}

function parseEntry(raw: unknown, path: readonly string[]): Parsed<GithubChecksEntry> {
  if (!isRec(raw))
    return { issues: [{ path, message: "a github-checks entry must be an object" }] };
  const base = parseGithubRepoEntry(raw, path, "github-checks");
  if ("issues" in base) return base;
  const { required } = raw;
  const reqList = Array.isArray(required)
    ? required.filter((item): item is string => typeof item === "string" && item.length > 0)
    : [];
  if (!Array.isArray(required) || required.length === 0 || reqList.length !== required.length) {
    return {
      issues: [
        { path: [...path, "required"], message: "required must be a non-empty list of strings" },
      ],
    };
  }
  const after = parseAfter(raw, path);
  if ("issues" in after) return after;
  return { value: { ...base.value, required: reqList, ...after.value } };
}

const params: StandardSchema<GithubChecksParams> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (raw) => {
      const parsed = parseGithubRepoParams(raw, "github-checks", parseEntry);
      if ("issues" in parsed) return parsed;
      if (!isRec(raw) || !("byRepo" in parsed.value)) return parsed;
      const after = parseAfter(raw, []);
      if ("issues" in after) return after;
      return { value: { ...parsed.value, ...after.value } };
    },
  },
};

function mergeState(states: Map<string, CheckState>, name: string, next: CheckState): void {
  const prev = states.get(name);
  const combined: CheckState =
    prev === "failed" || next === "failed"
      ? "failed"
      : prev === "pending" || next === "pending"
        ? "pending"
        : "green";
  states.set(name, combined);
}

function applyAfterFloor(
  state: CheckState,
  timestampMs: number | undefined,
  afterMs: number | undefined,
): CheckState {
  if (
    afterMs !== undefined &&
    state === "failed" &&
    timestampMs !== undefined &&
    timestampMs <= afterMs
  ) {
    return "pending";
  }
  return state;
}

function resolveAfterMs(
  entry: GithubChecksEntry,
  p: GithubChecksParams,
  args: Readonly<Record<string, unknown>>,
): number | undefined {
  const raw: unknown =
    entry.after !== undefined ? entry.after : p.after !== undefined ? p.after : args["after"];
  if (raw === undefined || raw === "") return undefined;
  if (typeof raw !== "string") {
    throw new ObserverError("INVALID_OBSERVER_PARAMS", 'field "after" must be a string');
  }
  const parsed = parseIsoMs(raw);
  if (parsed === undefined) {
    throw new ObserverError(
      "INVALID_OBSERVER_PARAMS",
      `invalid ISO-8601 timestamp for "after": ${JSON.stringify(raw)}`,
    );
  }
  return parsed;
}

const CHECK_RUNS_PER_PAGE = 100;
const MAX_CHECK_RUN_PAGES = 10;

interface CheckRunCandidate {
  readonly state: CheckState;
  readonly detail: RunDetail;
  readonly numericId?: string;
  readonly index: number;
}

function parseNumericId(value: unknown): string | undefined {
  if (typeof value === "number" && Number.isSafeInteger(value) && value >= 0) {
    return String(value);
  }
  if (typeof value === "string" && /^\d+$/.test(value)) {
    return value.replace(/^0+(?=\d)/, "");
  }
  return undefined;
}

function compareUnsignedIntStrings(a: string, b: string): number {
  if (a.length !== b.length) return a.length - b.length;
  return a < b ? -1 : a > b ? 1 : 0;
}

function compareOptionalNumber(a: number | undefined, b: number | undefined): number {
  if (a === b) return 0;
  if (a === undefined) return -1;
  if (b === undefined) return 1;
  return a < b ? -1 : 1;
}

function compareOptionalUnsignedInt(a: string | undefined, b: string | undefined): number {
  if (a === b) return 0;
  if (a === undefined) return -1;
  if (b === undefined) return 1;
  return compareUnsignedIntStrings(a, b);
}

function compareCandidates(a: CheckRunCandidate, b: CheckRunCandidate, allHaveId: boolean): number {
  if (allHaveId) {
    const byId = compareOptionalUnsignedInt(a.numericId, b.numericId);
    if (byId !== 0) return byId;
    const byStart = compareOptionalNumber(a.detail.startedAtMs, b.detail.startedAtMs);
    if (byStart !== 0) return byStart;
    return a.index - b.index;
  }
  const byStart = compareOptionalNumber(a.detail.startedAtMs, b.detail.startedAtMs);
  if (byStart !== 0) return byStart;
  const byId = compareOptionalUnsignedInt(a.numericId, b.numericId);
  if (byId !== 0) return byId;
  return a.index - b.index;
}

function selectLatestCandidate(
  candidates: readonly [CheckRunCandidate, ...CheckRunCandidate[]],
): CheckRunCandidate {
  const allHaveId = candidates.every((c) => c.numericId !== undefined);
  const [first, ...rest] = candidates;
  let best = first;
  for (const next of rest) {
    if (compareCandidates(next, best, allHaveId) > 0) {
      best = next;
    }
  }
  return best;
}

function fetchAllCheckRuns(powers: WorldPowers, base: string): readonly unknown[] {
  const all: unknown[] = [];
  let expectedTotal: number | undefined;
  for (let page = 1; page <= MAX_CHECK_RUN_PAGES; page++) {
    const doc = getGithubJsonObject(
      powers,
      `${base}/check-runs?per_page=${String(CHECK_RUNS_PER_PAGE)}&page=${String(page)}`,
    );
    const list: unknown = doc["check_runs"];
    if (!Array.isArray(list)) {
      throw new ObserverError(
        "GITHUB_API_ERROR",
        `GitHub check-runs page ${String(page)} returned non-array "check_runs"`,
      );
    }
    const pageTotal =
      typeof doc["total_count"] === "number" && Number.isFinite(doc["total_count"])
        ? doc["total_count"]
        : undefined;
    if (pageTotal !== undefined) expectedTotal = pageTotal;
    const totalCount = pageTotal ?? expectedTotal;
    if (list.length === 0) {
      if (totalCount !== undefined && all.length < totalCount) {
        throw new ObserverError(
          "GITHUB_API_ERROR",
          `GitHub check-runs page ${String(page)} returned empty "check_runs" with ${String(all.length)}/${String(totalCount)} runs fetched`,
        );
      }
      return all;
    }
    for (const item of list as readonly unknown[]) all.push(item);
    if (totalCount !== undefined) {
      if (all.length >= totalCount) return all;
    } else if (list.length < CHECK_RUNS_PER_PAGE) {
      return all;
    }
  }
  throw new ObserverError(
    "GITHUB_API_ERROR",
    `GitHub check-runs pagination exceeded ${String(MAX_CHECK_RUN_PAGES)} pages (${String(all.length)} runs fetched)`,
  );
}

function collectCheckRuns(
  list: readonly unknown[],
  states: Map<string, CheckState>,
  runs: RunDetail[],
  afterMs: number | undefined,
): void {
  const candidatesByName = new Map<string, [CheckRunCandidate, ...CheckRunCandidate[]]>();
  let index = 0;
  for (const item of list) {
    if (!isRec(item)) continue;
    const name = item["name"];
    if (typeof name !== "string") continue;
    const status = item["status"];
    const conclusion = item["conclusion"];
    const state: CheckState =
      status !== "completed"
        ? "pending"
        : conclusion === "success" || conclusion === "neutral" || conclusion === "skipped"
          ? "green"
          : "failed";
    const runId = jsonId(item["id"]);
    const numericId = parseNumericId(item["id"]);
    const url = nonEmpty(item["html_url"]) ?? nonEmpty(item["details_url"]);
    const startedAtMs = parseIsoMs(item["started_at"]);
    const completedAtMs = parseIsoMs(item["completed_at"]);
    const candidate: CheckRunCandidate = {
      state,
      detail: {
        name,
        ...(runId !== undefined ? { runId } : {}),
        ...(url !== undefined ? { url } : {}),
        ...(startedAtMs !== undefined ? { startedAtMs } : {}),
        ...(completedAtMs !== undefined ? { completedAtMs } : {}),
      },
      ...(numericId !== undefined ? { numericId } : {}),
      index: index++,
    };
    const group = candidatesByName.get(name);
    if (group === undefined) {
      candidatesByName.set(name, [candidate]);
    } else {
      group.push(candidate);
    }
  }
  for (const [name, candidates] of candidatesByName) {
    const latest = selectLatestCandidate(candidates);
    const effectiveState = applyAfterFloor(
      latest.state,
      latest.detail.completedAtMs ?? latest.detail.startedAtMs,
      afterMs,
    );
    mergeState(states, name, effectiveState);
    runs.push(latest.detail);
  }
}

function collectStatuses(
  doc: Readonly<Record<string, unknown>>,
  states: Map<string, CheckState>,
  runs: RunDetail[],
  afterMs: number | undefined,
): void {
  const list = doc["statuses"];
  if (!Array.isArray(list)) return;
  for (const item of list) {
    if (!isRec(item)) continue;
    const ctx = item["context"];
    if (typeof ctx !== "string") continue;
    const rawState = item["state"];
    const state: CheckState =
      rawState === "success" ? "green" : rawState === "pending" ? "pending" : "failed";
    const updatedAtMs = parseIsoMs(item["updated_at"]) ?? parseIsoMs(item["created_at"]);
    mergeState(states, ctx, applyAfterFloor(state, updatedAtMs, afterMs));
    const runId = jsonId(item["id"]);
    const url = nonEmpty(item["target_url"]);
    runs.push({
      name: ctx,
      ...(runId !== undefined ? { runId } : {}),
      ...(url !== undefined ? { url } : {}),
      ...(updatedAtMs !== undefined ? { updatedAtMs } : {}),
    });
  }
}

function buildEvidence(
  required: readonly string[],
  runs: readonly RunDetail[],
): Evidence | undefined {
  const wanted = new Set(required);
  const refs: EvidenceRef[] = [];
  const seen = new Set<string>();
  let minStart: number | undefined;
  let maxEnd: number | undefined;
  for (const run of runs) {
    if (!wanted.has(run.name)) continue;
    const id = run.runId ?? nonEmpty(run.name);
    const key = `${id ?? ""}\0${run.url ?? ""}`;
    if (!seen.has(key)) {
      seen.add(key);
      refs.push({
        kind: "check-run",
        ...(id !== undefined ? { id } : {}),
        ...(run.url !== undefined ? { url: run.url } : {}),
      });
    }
    if (
      run.startedAtMs !== undefined &&
      run.completedAtMs !== undefined &&
      run.completedAtMs >= run.startedAtMs
    ) {
      minStart = minStart === undefined ? run.startedAtMs : Math.min(minStart, run.startedAtMs);
      maxEnd = maxEnd === undefined ? run.completedAtMs : Math.max(maxEnd, run.completedAtMs);
    }
  }
  const durationMs =
    minStart !== undefined && maxEnd !== undefined && maxEnd >= minStart
      ? maxEnd - minStart
      : undefined;
  if (refs.length === 0 && durationMs === undefined) return undefined;
  return {
    ...(refs.length > 0 ? { refs } : {}),
    ...(durationMs !== undefined ? { durationMs } : {}),
  };
}

/**
 * std's github-checks observer, written on the public SDK over `powers.network`.
 * Reads GitHub check-runs and commit statuses for a commit SHA and evaluates `required`.
 */
export const githubChecksObserver: Observer<typeof GITHUB_CHECKS_OBSERVER_ID, GithubChecksParams> =
  defineObserver({
    id: GITHUB_CHECKS_OBSERVER_ID,
    params,
    observe: ({ args, params: p }, powers): Observed => {
      const { entry, base } = resolveGithubCommitTarget(p, args);
      const afterMs = resolveAfterMs(entry, p, args);
      const states = new Map<string, CheckState>();
      const runs: RunDetail[] = [];
      collectCheckRuns(fetchAllCheckRuns(powers, base), states, runs, afterMs);
      collectStatuses(getGithubJsonObject(powers, `${base}/status`), states, runs, afterMs);

      let allGreen = true;
      for (const reqName of entry.required) {
        const st = states.get(reqName);
        if (st === "failed") {
          const evidence = buildEvidence(entry.required, runs);
          return evidence === undefined ? { ok: false } : { ok: false, evidence };
        }
        if (st !== "green") allGreen = false;
      }
      if (!allGreen) return { ok: null };
      const evidence = buildEvidence(entry.required, runs);
      return evidence === undefined ? { ok: true } : { ok: true, evidence };
    },
  });

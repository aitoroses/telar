import { parseIsoUtc } from "../iso.js";
import {
  defineObserver,
  type Evidence,
  type EvidenceRef,
  type Observed,
  type Observer,
} from "../observer.js";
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
  type GithubRepoParams,
  type Parsed,
} from "./github-api.js";

/** One GitHub repo check-runs configuration. */
export interface GithubChecksEntry extends GithubRepoEntry {
  readonly required: readonly string[];
}

/** Direct GitHub repo config or a table keyed by the check's `repo`. */
export type GithubChecksParams = GithubRepoParams<GithubChecksEntry>;

export const GITHUB_CHECKS_OBSERVER_ID = "telar.std/observe/github-checks/1";

type CheckState = "green" | "pending" | "failed";

interface RunDetail {
  readonly name: string;
  readonly runId?: string;
  readonly url?: string;
  readonly startedAtMs?: number;
  readonly completedAtMs?: number;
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
  return { value: { ...base.value, required: reqList } };
}

const params: StandardSchema<GithubChecksParams> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (raw) => parseGithubRepoParams(raw, "github-checks", parseEntry),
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

function parseIsoMs(value: unknown): number | undefined {
  return typeof value === "string" ? parseIsoUtc(value) : undefined;
}

interface LatestCheckRun {
  readonly state: CheckState;
  readonly detail: RunDetail;
  readonly numericId?: string;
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

function isNewerCheckRun(prev: LatestCheckRun, next: LatestCheckRun): boolean {
  if (
    prev.numericId !== undefined &&
    next.numericId !== undefined &&
    prev.numericId !== next.numericId
  ) {
    return compareUnsignedIntStrings(next.numericId, prev.numericId) > 0;
  }
  if (
    prev.detail.startedAtMs !== undefined &&
    next.detail.startedAtMs !== undefined &&
    prev.detail.startedAtMs !== next.detail.startedAtMs
  ) {
    return next.detail.startedAtMs > prev.detail.startedAtMs;
  }
  return true;
}

function collectCheckRuns(
  doc: Readonly<Record<string, unknown>>,
  states: Map<string, CheckState>,
  runs: RunDetail[],
): void {
  const list = doc["check_runs"];
  if (!Array.isArray(list)) return;
  const latestByName = new Map<string, LatestCheckRun>();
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
    const candidate: LatestCheckRun = {
      state,
      detail: {
        name,
        ...(runId !== undefined ? { runId } : {}),
        ...(url !== undefined ? { url } : {}),
        ...(startedAtMs !== undefined ? { startedAtMs } : {}),
        ...(completedAtMs !== undefined ? { completedAtMs } : {}),
      },
      ...(numericId !== undefined ? { numericId } : {}),
    };
    const prev = latestByName.get(name);
    if (prev === undefined || isNewerCheckRun(prev, candidate)) {
      latestByName.set(name, candidate);
    }
  }
  for (const [name, latest] of latestByName) {
    mergeState(states, name, latest.state);
    runs.push(latest.detail);
  }
}

function collectStatuses(
  doc: Readonly<Record<string, unknown>>,
  states: Map<string, CheckState>,
  runs: RunDetail[],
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
    mergeState(states, ctx, state);
    const runId = jsonId(item["id"]);
    const url = nonEmpty(item["target_url"]);
    runs.push({
      name: ctx,
      ...(runId !== undefined ? { runId } : {}),
      ...(url !== undefined ? { url } : {}),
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
      const states = new Map<string, CheckState>();
      const runs: RunDetail[] = [];
      collectCheckRuns(getGithubJsonObject(powers, `${base}/check-runs`), states, runs);
      collectStatuses(getGithubJsonObject(powers, `${base}/status`), states, runs);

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

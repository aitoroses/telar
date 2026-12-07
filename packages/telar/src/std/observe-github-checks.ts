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
  compareOptionalNumber,
  compareOptionalUnsignedInt,
  fetchCommitPulls,
  fetchAllPages,
  getGithubJsonArray,
  getGithubJsonObject,
  isFullSha,
  isRec,
  jsonId,
  matchingPulls,
  nonEmpty,
  parseGithubRepoEntry,
  parseIsoMs,
  parseNumericId,
  parseGithubRepoParams,
  resolveGithubCommitTarget,
  selectMergedPull,
  type GithubRepoEntry,
  type Parsed,
  type PullSummary,
} from "./github-api.js";
import { readUnstartedGroups, withinRetries } from "./github-runs.js";

/** Which commit github-checks reads: the head itself, or the merge commit of a merged PR with that head. */
export type GithubChecksAt = "head" | "merge-commit";

/** One GitHub repo check-runs configuration. */
export interface GithubChecksEntry extends GithubRepoEntry {
  readonly required?: readonly string[];
  readonly requiredPrefixes?: readonly string[];
  readonly allReported?: boolean;
  readonly minChecks?: number;
  readonly exclude?: readonly string[];
  readonly after?: string;
  readonly at?: GithubChecksAt;
  readonly failOnMergeConflict?: boolean;
  readonly startupRetries?: number;
}

/** Direct GitHub repo config or a table keyed by the check's `repo`. */
export type GithubChecksParams =
  | GithubChecksEntry
  | {
      readonly byRepo: Readonly<Record<string, GithubChecksEntry>>;
      readonly repo?: string;
      readonly head?: string;
      readonly after?: string;
      readonly at?: GithubChecksAt;
      readonly failOnMergeConflict?: boolean;
      readonly startupRetries?: number;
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

function parseStringList(
  raw: Readonly<Record<string, unknown>>,
  key: string,
  path: readonly string[],
  nonEmptyList: boolean,
): Parsed<readonly string[] | undefined> {
  const value = raw[key];
  if (value === undefined) return { value: undefined };
  const list = Array.isArray(value)
    ? value.filter((item): item is string => typeof item === "string" && item.length > 0)
    : [];
  if (
    !Array.isArray(value) ||
    (nonEmptyList && value.length === 0) ||
    list.length !== value.length
  ) {
    return {
      issues: [
        {
          path: [...path, key],
          message: nonEmptyList
            ? `${key} must be a non-empty list of non-empty strings`
            : `${key} must be a list of non-empty strings`,
        },
      ],
    };
  }
  return { value: list };
}

function parseFailOnMergeConflict(
  raw: Readonly<Record<string, unknown>>,
  path: readonly string[],
): Parsed<{ readonly failOnMergeConflict?: boolean }> {
  const value = raw["failOnMergeConflict"];
  if (value === undefined) return { value: {} };
  if (typeof value !== "boolean") {
    return {
      issues: [
        {
          path: [...path, "failOnMergeConflict"],
          message: "failOnMergeConflict must be a boolean",
        },
      ],
    };
  }
  return { value: { failOnMergeConflict: value } };
}

function parseStartupRetries(
  raw: Readonly<Record<string, unknown>>,
  path: readonly string[],
): Parsed<{ readonly startupRetries?: number }> {
  const value = raw["startupRetries"];
  if (value === undefined) return { value: {} };
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    return {
      issues: [
        {
          path: [...path, "startupRetries"],
          message: "startupRetries must be a non-negative safe integer",
        },
      ],
    };
  }
  return { value: { startupRetries: value } };
}

const AT_MESSAGE = 'at must be "head" or "merge-commit"';

function isAt(value: unknown): value is GithubChecksAt {
  return value === "head" || value === "merge-commit";
}

function parseAt(
  raw: Readonly<Record<string, unknown>>,
  path: readonly string[],
): Parsed<{ readonly at?: GithubChecksAt }> {
  const value = raw["at"];
  if (value === undefined) return { value: {} };
  if (!isAt(value)) return { issues: [{ path: [...path, "at"], message: AT_MESSAGE }] };
  return { value: { at: value } };
}

function parseEntry(raw: unknown, path: readonly string[]): Parsed<GithubChecksEntry> {
  if (!isRec(raw))
    return { issues: [{ path, message: "a github-checks entry must be an object" }] };
  const repo = parseGithubRepoEntry(raw, path, "github-checks");
  if ("issues" in repo) return repo;
  const required = parseStringList(raw, "required", path, true);
  if ("issues" in required) return required;
  const requiredPrefixes = parseStringList(raw, "requiredPrefixes", path, true);
  if ("issues" in requiredPrefixes) return requiredPrefixes;
  const allReported = raw["allReported"];
  if (allReported !== undefined && typeof allReported !== "boolean") {
    return {
      issues: [{ path: [...path, "allReported"], message: "allReported must be a boolean" }],
    };
  }
  const minChecks = raw["minChecks"];
  if (minChecks !== undefined) {
    if (allReported !== true) {
      return {
        issues: [
          {
            path: [...path, "minChecks"],
            message: "minChecks is only valid when allReported is true",
          },
        ],
      };
    }
    if (typeof minChecks !== "number" || !Number.isSafeInteger(minChecks) || minChecks < 1) {
      return {
        issues: [
          { path: [...path, "minChecks"], message: "minChecks must be a positive safe integer" },
        ],
      };
    }
  }
  const exclude = parseStringList(raw, "exclude", path, false);
  if ("issues" in exclude) return exclude;
  if (
    required.value === undefined &&
    requiredPrefixes.value === undefined &&
    allReported !== true
  ) {
    return {
      issues: [
        {
          path,
          message:
            "a github-checks entry must specify at least one of required, requiredPrefixes, or allReported: true",
        },
      ],
    };
  }
  const after = parseAfter(raw, path);
  if ("issues" in after) return after;
  const failOnMergeConflict = parseFailOnMergeConflict(raw, path);
  if ("issues" in failOnMergeConflict) return failOnMergeConflict;
  const at = parseAt(raw, path);
  if ("issues" in at) return at;
  const startupRetries = parseStartupRetries(raw, path);
  if ("issues" in startupRetries) return startupRetries;
  return {
    value: {
      ...repo.value,
      ...(required.value !== undefined ? { required: required.value } : {}),
      ...(requiredPrefixes.value !== undefined ? { requiredPrefixes: requiredPrefixes.value } : {}),
      ...(allReported !== undefined ? { allReported } : {}),
      ...(minChecks !== undefined ? { minChecks } : {}),
      ...(exclude.value !== undefined ? { exclude: exclude.value } : {}),
      ...after.value,
      ...at.value,
      ...failOnMergeConflict.value,
      ...startupRetries.value,
    },
  };
}

/** The params of github-checks, which github-unstarted and github-restart-runs share. */
export const githubChecksParams: StandardSchema<GithubChecksParams> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (raw) => {
      const parsed = parseGithubRepoParams(raw, "github-checks", parseEntry);
      if ("issues" in parsed) return parsed;
      if (!isRec(raw) || !("byRepo" in parsed.value)) return parsed;
      const after = parseAfter(raw, []);
      if ("issues" in after) return after;
      const failOnMergeConflict = parseFailOnMergeConflict(raw, []);
      if ("issues" in failOnMergeConflict) return failOnMergeConflict;
      const at = parseAt(raw, []);
      if ("issues" in at) return at;
      const startupRetries = parseStartupRetries(raw, []);
      if ("issues" in startupRetries) return startupRetries;
      return {
        value: {
          ...parsed.value,
          ...after.value,
          ...at.value,
          ...failOnMergeConflict.value,
          ...startupRetries.value,
        },
      };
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

export function resolveAfterMs(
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

export function resolveAt(
  entry: GithubChecksEntry,
  p: GithubChecksParams,
  args: Readonly<Record<string, unknown>>,
): GithubChecksAt {
  const raw: unknown = args["at"];
  if (raw !== undefined && !isAt(raw)) {
    throw new ObserverError(
      "INVALID_OBSERVER_PARAMS",
      `invalid "at" ${JSON.stringify(raw)}; expected "head" or "merge-commit"`,
    );
  }
  return entry.at ?? ("byRepo" in p ? p.at : undefined) ?? raw ?? "head";
}

/** How many startup failures of one workflow at a head are restarted before CI counts as failed. */
export function resolveStartupRetries(entry: GithubChecksEntry, p: GithubChecksParams): number {
  return entry.startupRetries ?? ("byRepo" in p ? p.startupRetries : undefined) ?? 0;
}

interface CheckRunCandidate {
  readonly state: CheckState;
  readonly detail: RunDetail;
  readonly numericId?: string;
  readonly index: number;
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

function fetchAllCheckRuns(powers: WorldPowers, commitUrl: string): readonly unknown[] {
  return fetchAllPages(powers, {
    endpoint: "check-runs",
    listKey: "check_runs",
    itemLabel: "runs",
    pageUrl: (query) => `${commitUrl}/check-runs?${query}`,
  });
}

function fetchAllStatuses(powers: WorldPowers, commitUrl: string): readonly unknown[] {
  return fetchAllPages(powers, {
    endpoint: "status",
    listKey: "statuses",
    itemLabel: "statuses",
    pageUrl: (query) => `${commitUrl}/status?${query}`,
  });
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
  list: readonly unknown[],
  states: Map<string, CheckState>,
  runs: RunDetail[],
  afterMs: number | undefined,
): void {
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

function evaluateChecks(
  entry: GithubChecksEntry,
  states: ReadonlyMap<string, CheckState>,
  runs: readonly RunDetail[],
): Observed {
  const hasRequired = entry.required !== undefined && entry.required.length > 0;
  const hasPrefixes = entry.requiredPrefixes !== undefined && entry.requiredPrefixes.length > 0;
  if (!hasRequired && !hasPrefixes && entry.allReported !== true) {
    throw new ObserverError(
      "INVALID_OBSERVER_PARAMS",
      "github-checks entry must specify at least one of required, requiredPrefixes, or allReported: true",
    );
  }
  const excluded = new Set(entry.exclude ?? []);
  const matched = new Set<string>();
  let allGreen = true;

  if (entry.allReported === true) {
    for (const name of states.keys()) {
      if (!excluded.has(name)) matched.add(name);
    }
    if (matched.size < (entry.minChecks ?? 1)) allGreen = false;
  }

  if (entry.requiredPrefixes !== undefined) {
    for (const prefix of entry.requiredPrefixes) {
      let found = false;
      for (const name of states.keys()) {
        if (!excluded.has(name) && name.startsWith(prefix)) {
          matched.add(name);
          found = true;
        }
      }
      if (!found) allGreen = false;
    }
  }

  if (entry.required !== undefined) {
    for (const reqName of entry.required) {
      matched.add(reqName);
      if (!states.has(reqName)) allGreen = false;
    }
  }

  const matchedList = [...matched];
  for (const name of matchedList) {
    const st = states.get(name);
    if (st === "failed") {
      const evidence = buildEvidence(matchedList, runs);
      return evidence === undefined ? { ok: false } : { ok: false, evidence };
    }
    if (st !== "green") allGreen = false;
  }
  if (!allGreen) return { ok: null };
  const evidence = buildEvidence(matchedList, runs);
  return evidence === undefined ? { ok: true } : { ok: true, evidence };
}

function detectMergeConflict(
  powers: WorldPowers,
  entry: GithubChecksEntry,
  target: CommitTarget,
): Observed {
  const { commitUrl, repoBase, head } = target;
  let unknownCommit = false;
  let rawPulls: readonly unknown[];
  try {
    rawPulls = getGithubJsonArray(powers, `${commitUrl}/pulls`, (status) => {
      if (status === 422) unknownCommit = true;
    });
  } catch (err) {
    if (unknownCommit) return { ok: null };
    throw err;
  }
  const openPulls = matchingPulls(rawPulls, head, entry.base).filter(
    (pr): pr is PullSummary & { readonly number: string } =>
      pr.state === "open" && pr.number !== undefined && /^\d+$/.test(pr.number),
  );
  for (const pr of openPulls) {
    const detail = getGithubJsonObject(powers, `${repoBase}/pulls/${pr.number}`);
    const detailHead = detail["head"];
    const detailSha = isRec(detailHead) ? nonEmpty(detailHead["sha"]) : undefined;
    if (detailSha === undefined || detailSha.toLowerCase() !== pr.headSha.toLowerCase()) continue;
    const detailBase = detail["base"];
    if (entry.base !== undefined && (!isRec(detailBase) || detailBase["ref"] !== entry.base)) {
      continue;
    }
    if (
      detail["state"] === "open" &&
      (detail["mergeable"] === false || detail["mergeable_state"] === "dirty")
    ) {
      const url = nonEmpty(detail["html_url"]) ?? pr.url;
      return {
        ok: false,
        evidence: {
          refs: [
            {
              kind: "pull-request",
              id: pr.number,
              ...(url !== undefined ? { url } : {}),
            },
          ],
        },
      };
    }
  }
  return { ok: null };
}

interface CommitTarget {
  readonly commitUrl: string;
  readonly repoBase: string;
  readonly head: string;
}

interface ChecksRead {
  readonly entry: GithubChecksEntry;
  readonly repoBase: string;
  readonly afterMs: number | undefined;
  readonly startupRetries: number;
}

function observeChecksAt(powers: WorldPowers, read: ChecksRead, sha: string): Observed {
  const checksBase = `${read.repoBase}/commits/${sha}`;
  const states = new Map<string, CheckState>();
  const runs: RunDetail[] = [];
  collectCheckRuns(fetchAllCheckRuns(powers, checksBase), states, runs, read.afterMs);
  collectStatuses(fetchAllStatuses(powers, checksBase), states, runs, read.afterMs);
  const verdict = evaluateChecks(read.entry, states, runs);
  if (verdict.ok !== null) return verdict;
  const spent = readUnstartedGroups(powers, read.repoBase, sha, {
    exclude: read.entry.exclude,
    afterMs: read.afterMs,
  }).filter((group) => !withinRetries(group, read.startupRetries));
  if (spent.length === 0) return verdict;
  return { ok: false, evidence: { refs: spent.flatMap((group) => group.refs) } };
}

/** The merged pull with this head (into `base` when given) whose merge commit is a full sha. */
export function mergedPullAt(
  powers: WorldPowers,
  commitUrl: string,
  head: string,
  base: string | undefined,
): (PullSummary & { readonly mergeCommitSha: string }) | undefined {
  const pr = selectMergedPull(matchingPulls(fetchCommitPulls(powers, commitUrl), head, base));
  const mergeCommitSha = pr?.mergeCommitSha;
  if (pr === undefined || !isFullSha(mergeCommitSha)) return undefined;
  return { ...pr, mergeCommitSha };
}

function observeMergeCommit(powers: WorldPowers, read: ChecksRead, target: CommitTarget): Observed {
  const pr = mergedPullAt(powers, target.commitUrl, target.head, read.entry.base);
  if (pr === undefined) return { ok: null };
  const { mergeCommitSha } = pr;
  const verdict = observeChecksAt(powers, read, mergeCommitSha);
  if (verdict.ok === null) return verdict;
  const prRefs: EvidenceRef[] =
    pr.number === undefined
      ? []
      : [{ kind: "pull-request", id: pr.number, ...(pr.url !== undefined ? { url: pr.url } : {}) }];
  return {
    ok: verdict.ok,
    evidence: {
      ...verdict.evidence,
      refs: [{ kind: "commit", id: mergeCommitSha }, ...prRefs, ...(verdict.evidence?.refs ?? [])],
    },
  };
}

/**
 * std's github-checks observer, written on the public SDK over `powers.network`.
 * Reads GitHub check-runs and commit statuses for a commit SHA, or with `at: "merge-commit"` for
 * the merge commit of the latest merged PR with that head (into `base` when the entry names one),
 * and evaluates `required`, `requiredPrefixes`, and `allReported`. A pending verdict also reads the
 * workflow runs at that commit: a workflow whose runs never started more than `startupRetries`
 * times (default 0) is failed CI, with every such run as a `workflow-run` ref.
 */
export const githubChecksObserver: Observer<typeof GITHUB_CHECKS_OBSERVER_ID, GithubChecksParams> =
  defineObserver({
    id: GITHUB_CHECKS_OBSERVER_ID,
    params: githubChecksParams,
    observe: ({ args, params: p }, powers): Observed => {
      const { entry, head, repoBase, commitUrl } = resolveGithubCommitTarget(p, args);
      const target = { commitUrl, repoBase, head };
      const read: ChecksRead = {
        entry,
        repoBase,
        afterMs: resolveAfterMs(entry, p, args),
        startupRetries: resolveStartupRetries(entry, p),
      };
      if (resolveAt(entry, p, args) === "merge-commit") {
        return observeMergeCommit(powers, read, target);
      }
      const verdict = observeChecksAt(powers, read, head);
      const failOnConflict =
        entry.failOnMergeConflict ?? ("byRepo" in p ? p.failOnMergeConflict : undefined) ?? false;
      if (verdict.ok !== null || !failOnConflict) return verdict;
      return detectMergeConflict(powers, entry, target);
    },
  });

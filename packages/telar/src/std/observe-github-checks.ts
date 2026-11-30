import { parseIsoUtc } from "../iso.js";
import {
  defineObserver,
  ObserverError,
  type Evidence,
  type EvidenceRef,
  type Observed,
  type Observer,
} from "../observer.js";
import type { WorldPowers } from "../powers.js";
import type { StandardSchema, StandardSchemaIssue } from "../standard-schema.js";

/** One GitHub repo check-runs configuration. */
export interface GithubChecksEntry {
  readonly owner: string;
  readonly name: string;
  readonly required: readonly string[];
  readonly head?: string;
  readonly apiScheme?: "http" | "https";
  readonly apiAuthority?: string;
  readonly secretRef?: string;
}

/** Direct GitHub repo config or a table keyed by the check's `repo`. */
export type GithubChecksParams =
  | GithubChecksEntry
  | {
      readonly byRepo: Readonly<Record<string, GithubChecksEntry>>;
      readonly repo?: string;
      readonly head?: string;
      readonly apiScheme?: "http" | "https";
      readonly apiAuthority?: string;
      readonly secretRef?: string;
    };

export const GITHUB_CHECKS_OBSERVER_ID = "telar.std/observe/github-checks/1";

type Issues = readonly StandardSchemaIssue[];
type Parsed<T> = { readonly value: T } | { readonly issues: Issues };
type CheckState = "green" | "pending" | "failed";

interface RunDetail {
  readonly name: string;
  readonly runId?: string;
  readonly url?: string;
  readonly startedAtMs?: number;
  readonly completedAtMs?: number;
}

const SLUG_RE = /^[^\s/?#]+$/;
const HEX_SHA_RE = /^[0-9a-fA-F]+$/;

const isRec = (value: unknown): value is Readonly<Record<string, unknown>> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const nonEmpty = (value: unknown): string | undefined =>
  typeof value === "string" && value.length > 0 ? value : undefined;

function optStr(
  raw: Readonly<Record<string, unknown>>,
  key: string,
  path: readonly string[],
): Parsed<{ readonly [k: string]: string }> {
  const value = raw[key];
  if (value === undefined) return { value: {} };
  return typeof value === "string"
    ? { value: { [key]: value } }
    : { issues: [{ path: [...path, key], message: `${key} must be a string` }] };
}

function optScheme(
  raw: Readonly<Record<string, unknown>>,
  path: readonly string[],
): Parsed<{ readonly apiScheme?: "http" | "https" }> {
  const value = raw["apiScheme"];
  if (value === undefined) return { value: {} };
  if (value === "http" || value === "https") return { value: { apiScheme: value } };
  return {
    issues: [{ path: [...path, "apiScheme"], message: 'apiScheme must be "http" or "https"' }],
  };
}

function parseEntry(raw: unknown, path: readonly string[]): Parsed<GithubChecksEntry> {
  if (!isRec(raw))
    return { issues: [{ path, message: "a github-checks entry must be an object" }] };
  const { owner, name, required } = raw;
  if (typeof owner !== "string" || !SLUG_RE.test(owner)) {
    return { issues: [{ path: [...path, "owner"], message: "owner must be a non-empty slug" }] };
  }
  if (typeof name !== "string" || !SLUG_RE.test(name)) {
    return { issues: [{ path: [...path, "name"], message: "name must be a non-empty slug" }] };
  }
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
  const head = optStr(raw, "head", path);
  const scheme = optScheme(raw, path);
  const authority = optStr(raw, "apiAuthority", path);
  const sec = optStr(raw, "secretRef", path);
  if ("issues" in head) return head;
  if ("issues" in scheme) return scheme;
  if ("issues" in authority) return authority;
  if ("issues" in sec) return sec;
  return {
    value: {
      owner,
      name,
      required: reqList,
      ...head.value,
      ...scheme.value,
      ...authority.value,
      ...sec.value,
    },
  };
}

function parseParams(raw: unknown): Parsed<GithubChecksParams> {
  if (!isRec(raw)) return { issues: [{ path: [], message: "params must be an object" }] };
  const head = optStr(raw, "head", []);
  const scheme = optScheme(raw, []);
  const authority = optStr(raw, "apiAuthority", []);
  const sec = optStr(raw, "secretRef", []);
  if ("issues" in head) return head;
  if ("issues" in scheme) return scheme;
  if ("issues" in authority) return authority;
  if ("issues" in sec) return sec;
  if ("byRepo" in raw) {
    const rawTable = raw["byRepo"];
    if (!isRec(rawTable)) {
      return {
        issues: [
          { path: ["byRepo"], message: "byRepo must be an object of github-checks entries" },
        ],
      };
    }
    const table: Record<string, GithubChecksEntry> = {};
    for (const [key, entry] of Object.entries(rawTable)) {
      const parsed = parseEntry(entry, ["byRepo", key]);
      if ("issues" in parsed) return parsed;
      table[key] = parsed.value;
    }
    const repo = optStr(raw, "repo", []);
    if ("issues" in repo) return repo;
    return {
      value: {
        byRepo: table,
        ...repo.value,
        ...head.value,
        ...scheme.value,
        ...authority.value,
        ...sec.value,
      },
    };
  }
  return parseEntry(raw, []);
}

const params: StandardSchema<GithubChecksParams> = {
  "~standard": { version: 1, vendor: "telar.std", validate: parseParams },
};

function selectEntry(
  p: GithubChecksParams,
  args: Readonly<Record<string, unknown>>,
): GithubChecksEntry {
  if (!("byRepo" in p)) return p;
  const repo = p.repo ?? args["repo"];
  if (typeof repo !== "string") {
    throw new ObserverError("INVALID_OBSERVER_PARAMS", 'missing string "repo" for byRepo lookup');
  }
  const entry = p.byRepo[repo];
  if (entry === undefined) {
    throw new ObserverError("INVALID_OBSERVER_PARAMS", `no observer entry in byRepo for "${repo}"`);
  }
  return entry;
}

function getGithubJson(
  powers: WorldPowers,
  url: string,
  secretRef: string | undefined,
): Readonly<Record<string, unknown>> {
  const resp = powers.network({
    url,
    method: "GET",
    headers: { Accept: "application/vnd.github+json", "User-Agent": "telar-std" },
    ...(secretRef !== undefined ? { bearerSecret: secretRef } : {}),
  });
  if (resp.status < 200 || resp.status >= 300) {
    throw new ObserverError(
      "GITHUB_API_ERROR",
      `GitHub API error (status ${String(resp.status)}): ${resp.body}`,
    );
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(resp.body);
  } catch (err) {
    throw new ObserverError("INVALID_OBSERVER_RESPONSE", `invalid GitHub JSON: ${String(err)}`);
  }
  if (!isRec(parsed)) {
    throw new ObserverError("INVALID_OBSERVER_RESPONSE", "GitHub response must be a JSON object");
  }
  return parsed;
}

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

function jsonId(value: unknown): string | undefined {
  if (typeof value === "number" && Number.isFinite(value)) return String(value);
  return nonEmpty(value);
}

function parseIsoMs(value: unknown): number | undefined {
  return typeof value === "string" ? parseIsoUtc(value) : undefined;
}

function collectCheckRuns(
  doc: Readonly<Record<string, unknown>>,
  states: Map<string, CheckState>,
  runs: RunDetail[],
): void {
  const list = doc["check_runs"];
  if (!Array.isArray(list)) return;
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
    mergeState(states, name, state);
    const runId = jsonId(item["id"]);
    const url = nonEmpty(item["html_url"]) ?? nonEmpty(item["details_url"]);
    const startedAtMs = parseIsoMs(item["started_at"]);
    const completedAtMs = parseIsoMs(item["completed_at"]);
    runs.push({
      name,
      ...(runId !== undefined ? { runId } : {}),
      ...(url !== undefined ? { url } : {}),
      ...(startedAtMs !== undefined ? { startedAtMs } : {}),
      ...(completedAtMs !== undefined ? { completedAtMs } : {}),
    });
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
      const entry = selectEntry(p, args);
      const head = nonEmpty(entry.head) ?? nonEmpty(p.head) ?? nonEmpty(args["head"]);
      if (head === undefined || !HEX_SHA_RE.test(head)) {
        throw new ObserverError(
          "INVALID_OBSERVER_PARAMS",
          head === undefined
            ? 'missing non-empty string field "head"'
            : `invalid commit sha "${head}"`,
        );
      }
      const scheme = entry.apiScheme ?? p.apiScheme ?? "https";
      const authority =
        nonEmpty(entry.apiAuthority) ?? nonEmpty(p.apiAuthority) ?? "api.github.com";
      const secretRef = nonEmpty(entry.secretRef) ?? nonEmpty(p.secretRef);
      const base = `${scheme}://${authority}/repos/${entry.owner}/${entry.name}/commits/${head}`;
      const states = new Map<string, CheckState>();
      const runs: RunDetail[] = [];
      collectCheckRuns(getGithubJson(powers, `${base}/check-runs`, secretRef), states, runs);
      collectStatuses(getGithubJson(powers, `${base}/status`, secretRef), states, runs);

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

import { parseIsoUtc } from "../iso.js";
import { ObserverError } from "../observer.js";
import type { WorldPowers } from "../powers.js";
import type { StandardSchemaIssue } from "../standard-schema.js";

type Issues = readonly StandardSchemaIssue[];
export type Parsed<T> = { readonly value: T } | { readonly issues: Issues };

export interface GithubRepoEntry {
  readonly owner: string;
  readonly name: string;
  readonly head?: string;
  readonly base?: string;
  readonly apiScheme?: "http" | "https";
  readonly apiAuthority?: string;
}

export type GithubRepoParams<Entry extends GithubRepoEntry> =
  | Entry
  | {
      readonly byRepo: Readonly<Record<string, Entry>>;
      readonly repo?: string;
      readonly head?: string;
      readonly apiScheme?: "http" | "https";
      readonly apiAuthority?: string;
    };

const SLUG_RE = /^[^\s/?#]+$/;
const HEX_SHA_RE = /^[0-9a-fA-F]+$/;

export const isRec = (value: unknown): value is Readonly<Record<string, unknown>> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

export const nonEmpty = (value: unknown): string | undefined =>
  typeof value === "string" && value.length > 0 ? value : undefined;

export function jsonId(value: unknown): string | undefined {
  if (typeof value === "number" && Number.isFinite(value)) return String(value);
  return nonEmpty(value);
}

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

function optBranch(
  raw: Readonly<Record<string, unknown>>,
  path: readonly string[],
): Parsed<{ readonly base?: string }> {
  const value = raw["base"];
  if (value === undefined) return { value: {} };
  if (typeof value === "string" && value.length > 0) return { value: { base: value } };
  return {
    issues: [{ path: [...path, "base"], message: "base must be a non-empty branch name" }],
  };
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

export function parseGithubRepoEntry(
  raw: unknown,
  path: readonly string[],
  label: string,
): Parsed<GithubRepoEntry> {
  if (!isRec(raw)) return { issues: [{ path, message: `a ${label} entry must be an object` }] };
  const { owner, name } = raw;
  if (typeof owner !== "string" || !SLUG_RE.test(owner)) {
    return { issues: [{ path: [...path, "owner"], message: "owner must be a non-empty slug" }] };
  }
  if (typeof name !== "string" || !SLUG_RE.test(name)) {
    return { issues: [{ path: [...path, "name"], message: "name must be a non-empty slug" }] };
  }
  const head = optStr(raw, "head", path);
  const branch = optBranch(raw, path);
  const scheme = optScheme(raw, path);
  const authority = optStr(raw, "apiAuthority", path);
  if ("issues" in head) return head;
  if ("issues" in branch) return branch;
  if ("issues" in scheme) return scheme;
  if ("issues" in authority) return authority;
  return {
    value: {
      owner,
      name,
      ...head.value,
      ...branch.value,
      ...scheme.value,
      ...authority.value,
    },
  };
}

export function parseGithubRepoParams<Entry extends GithubRepoEntry>(
  raw: unknown,
  label: string,
  parseEntry: (raw: unknown, path: readonly string[]) => Parsed<Entry>,
): Parsed<GithubRepoParams<Entry>> {
  if (!isRec(raw)) return { issues: [{ path: [], message: "params must be an object" }] };
  const head = optStr(raw, "head", []);
  const scheme = optScheme(raw, []);
  const authority = optStr(raw, "apiAuthority", []);
  if ("issues" in head) return head;
  if ("issues" in scheme) return scheme;
  if ("issues" in authority) return authority;
  if ("byRepo" in raw) {
    const rawTable = raw["byRepo"];
    if (!isRec(rawTable)) {
      return {
        issues: [{ path: ["byRepo"], message: `byRepo must be an object of ${label} entries` }],
      };
    }
    const table: Record<string, Entry> = {};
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
      },
    };
  }
  return parseEntry(raw, []);
}

function selectGithubRepoEntry<Entry extends GithubRepoEntry>(
  p: GithubRepoParams<Entry>,
  args: Readonly<Record<string, unknown>>,
): Entry {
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

export function resolveGithubCommitTarget<Entry extends GithubRepoEntry>(
  p: GithubRepoParams<Entry>,
  args: Readonly<Record<string, unknown>>,
): {
  readonly entry: Entry;
  readonly head: string;
  readonly repoBase: string;
  readonly commitUrl: string;
} {
  const entry = selectGithubRepoEntry(p, args);
  const head = nonEmpty(entry.head) ?? nonEmpty(p.head) ?? nonEmpty(args["head"]);
  if (head === undefined || !HEX_SHA_RE.test(head)) {
    throw new ObserverError(
      "INVALID_OBSERVER_PARAMS",
      head === undefined ? 'missing non-empty string field "head"' : `invalid commit sha "${head}"`,
    );
  }
  const scheme = entry.apiScheme ?? p.apiScheme ?? "https";
  const authority = nonEmpty(entry.apiAuthority) ?? nonEmpty(p.apiAuthority) ?? "api.github.com";
  const repoBase = `${scheme}://${authority}/repos/${entry.owner}/${entry.name}`;
  return {
    entry,
    head,
    repoBase,
    commitUrl: `${repoBase}/commits/${head}`,
  };
}

export interface PullSummary {
  readonly number?: string;
  readonly headSha: string;
  readonly url?: string;
  readonly state?: string;
  readonly mergedAt?: string;
  readonly mergeCommitSha?: string;
  readonly baseRef?: string;
}

export function matchingPulls(
  rawList: readonly unknown[],
  head: string,
  base?: string,
): PullSummary[] {
  const want = head.toLowerCase();
  const out: PullSummary[] = [];
  for (const item of rawList) {
    if (!isRec(item)) continue;
    const prHead = item["head"];
    if (!isRec(prHead)) continue;
    const sha = nonEmpty(prHead["sha"]);
    if (sha === undefined || !sha.toLowerCase().startsWith(want)) continue;
    const prBase = item["base"];
    const baseRef = isRec(prBase) ? nonEmpty(prBase["ref"]) : undefined;
    if (base !== undefined && baseRef !== base) continue;
    const number = jsonId(item["number"]);
    const url = nonEmpty(item["html_url"]);
    const state = nonEmpty(item["state"]);
    const mergedAt = nonEmpty(item["merged_at"]);
    const mergeCommitSha = nonEmpty(item["merge_commit_sha"]);
    out.push({
      headSha: sha,
      ...(number !== undefined ? { number } : {}),
      ...(url !== undefined ? { url } : {}),
      ...(state !== undefined ? { state } : {}),
      ...(mergedAt !== undefined ? { mergedAt } : {}),
      ...(mergeCommitSha !== undefined ? { mergeCommitSha } : {}),
      ...(baseRef !== undefined ? { baseRef } : {}),
    });
  }
  return out;
}

const ISO_TS_RE =
  /^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.(\d{1,9}))?(Z|([+-])(\d{2}):(\d{2}))$/;

export function parseIsoMs(value: unknown): number | undefined {
  if (typeof value !== "string") return undefined;
  const direct = parseIsoUtc(value);
  if (direct !== undefined) return direct;
  const m = ISO_TS_RE.exec(value);
  if (m === null) return undefined;
  const stamp = m[1];
  const frac = m[2];
  const tz = m[3];
  if (stamp === undefined || tz === undefined) return undefined;
  const normalized =
    frac === undefined ? `${stamp}Z` : `${stamp}.${frac.slice(0, 3).padEnd(3, "0")}Z`;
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

export function parseNumericId(value: unknown): string | undefined {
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

export function compareOptionalNumber(a: number | undefined, b: number | undefined): number {
  if (a === b) return 0;
  if (a === undefined) return -1;
  if (b === undefined) return 1;
  return a < b ? -1 : 1;
}

export function compareOptionalUnsignedInt(a: string | undefined, b: string | undefined): number {
  if (a === b) return 0;
  if (a === undefined) return -1;
  if (b === undefined) return 1;
  return compareUnsignedIntStrings(a, b);
}

function compareMergedPulls(a: PullSummary, b: PullSummary): number {
  const byMergedAt = compareOptionalNumber(parseIsoMs(a.mergedAt), parseIsoMs(b.mergedAt));
  if (byMergedAt !== 0) return byMergedAt;
  return compareOptionalUnsignedInt(parseNumericId(a.number), parseNumericId(b.number));
}

/** The merged pull GitHub merged last: latest `merged_at`, then the larger pull number. */
export function latestMerged<Pull extends PullSummary>(pulls: readonly Pull[]): Pull | undefined {
  let best: Pull | undefined;
  for (const pr of pulls) {
    if (pr.mergedAt === undefined) continue;
    if (best === undefined || compareMergedPulls(pr, best) > 0) best = pr;
  }
  return best;
}

const FULL_SHA_RE = /^[0-9a-f]{40}$/i;

/** Whether `sha` is a full 40-hex commit id. */
export function isFullSha(sha: string | undefined): sha is string {
  return sha !== undefined && FULL_SHA_RE.test(sha);
}

/**
 * The merged pull both GitHub observers report for a head: among merged pulls, those with a
 * 40-hex `merge_commit_sha` when any exist, then the latest `merged_at` and the larger number.
 */
export function selectMergedPull<Pull extends PullSummary>(
  pulls: readonly Pull[],
): Pull | undefined {
  const merged = pulls.filter((pr) => pr.mergedAt !== undefined);
  const withCommit = merged.filter((pr) => isFullSha(pr.mergeCommitSha));
  return latestMerged(withCommit.length > 0 ? withCommit : merged);
}

export const GITHUB_PAGE_SIZE = 100;
export const MAX_GITHUB_PAGES = 10;

/** Every pull GitHub associates with a commit, read 100 per page up to 10 pages. */
export function fetchCommitPulls(
  powers: WorldPowers,
  commitUrl: string,
  onErrorStatus?: (status: number, body: string) => void,
): readonly unknown[] {
  const all: unknown[] = [];
  for (let page = 1; page <= MAX_GITHUB_PAGES; page++) {
    const list = getGithubJsonArray(
      powers,
      `${commitUrl}/pulls?per_page=${String(GITHUB_PAGE_SIZE)}&page=${String(page)}`,
      onErrorStatus,
    );
    for (const item of list) all.push(item);
    if (list.length < GITHUB_PAGE_SIZE) return all;
  }
  throw new ObserverError(
    "GITHUB_API_ERROR",
    `GitHub pulls pagination exceeded ${String(MAX_GITHUB_PAGES)} pages (${String(all.length)} pull requests fetched)`,
  );
}

/** One GitHub list endpoint: its name in errors, the key of its list, and the URL of a page. */
export interface GithubListPages {
  readonly endpoint: string;
  readonly listKey: string;
  readonly itemLabel: string;
  readonly pageUrl: (query: string) => string;
}

/** Every item of a GitHub list endpoint, read 100 per page up to 10 pages, held to `total_count`. */
export function fetchAllPages(powers: WorldPowers, list: GithubListPages): readonly unknown[] {
  const { endpoint, listKey, itemLabel } = list;
  const all: unknown[] = [];
  let expectedTotal: number | undefined;
  for (let page = 1; page <= MAX_GITHUB_PAGES; page++) {
    const doc = getGithubJsonObject(
      powers,
      list.pageUrl(`per_page=${String(GITHUB_PAGE_SIZE)}&page=${String(page)}`),
    );
    const items: unknown = doc[listKey];
    if (!Array.isArray(items)) {
      throw new ObserverError(
        "GITHUB_API_ERROR",
        `GitHub ${endpoint} page ${String(page)} returned non-array "${listKey}"`,
      );
    }
    const pageTotal =
      typeof doc["total_count"] === "number" && Number.isFinite(doc["total_count"])
        ? doc["total_count"]
        : undefined;
    if (pageTotal !== undefined) expectedTotal = pageTotal;
    const totalCount = pageTotal ?? expectedTotal;
    if (items.length === 0) {
      if (totalCount !== undefined && all.length < totalCount) {
        throw new ObserverError(
          "GITHUB_API_ERROR",
          `GitHub ${endpoint} page ${String(page)} returned empty "${listKey}" with ${String(all.length)}/${String(totalCount)} ${itemLabel} fetched`,
        );
      }
      return all;
    }
    for (const item of items as readonly unknown[]) all.push(item);
    if (totalCount !== undefined) {
      if (all.length >= totalCount) return all;
    } else if (items.length < GITHUB_PAGE_SIZE) {
      return all;
    }
  }
  throw new ObserverError(
    "GITHUB_API_ERROR",
    `GitHub ${endpoint} pagination exceeded ${String(MAX_GITHUB_PAGES)} pages (${String(all.length)} ${itemLabel} fetched)`,
  );
}

export function getGithubJson(
  powers: WorldPowers,
  url: string,
  onErrorStatus?: (status: number, body: string) => void,
): unknown {
  const resp = powers.network({
    url,
    method: "GET",
    headers: { Accept: "application/vnd.github+json", "User-Agent": "telar-std" },
  });
  if (resp.status < 200 || resp.status >= 300) {
    onErrorStatus?.(resp.status, resp.body);
    throw new ObserverError(
      "GITHUB_API_ERROR",
      `GitHub API error (status ${String(resp.status)}): ${resp.body}`,
    );
  }
  try {
    return JSON.parse(resp.body);
  } catch (err) {
    throw new ObserverError("INVALID_OBSERVER_RESPONSE", `invalid GitHub JSON: ${String(err)}`);
  }
}

export function getGithubJsonObject(
  powers: WorldPowers,
  url: string,
): Readonly<Record<string, unknown>> {
  const parsed = getGithubJson(powers, url);
  if (!isRec(parsed)) {
    throw new ObserverError("INVALID_OBSERVER_RESPONSE", "GitHub response must be a JSON object");
  }
  return parsed;
}

export function getGithubJsonArray(
  powers: WorldPowers,
  url: string,
  onErrorStatus?: (status: number, body: string) => void,
): readonly unknown[] {
  const parsed = getGithubJson(powers, url, onErrorStatus);
  if (!Array.isArray(parsed)) {
    throw new ObserverError("INVALID_OBSERVER_RESPONSE", "GitHub response must be a JSON array");
  }
  return parsed;
}

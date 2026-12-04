import { ObserverError } from "../observer.js";
import type { WorldPowers } from "../powers.js";
import type { StandardSchemaIssue } from "../standard-schema.js";

type Issues = readonly StandardSchemaIssue[];
export type Parsed<T> = { readonly value: T } | { readonly issues: Issues };

export interface GithubRepoEntry {
  readonly owner: string;
  readonly name: string;
  readonly head?: string;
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
  const scheme = optScheme(raw, path);
  const authority = optStr(raw, "apiAuthority", path);
  if ("issues" in head) return head;
  if ("issues" in scheme) return scheme;
  if ("issues" in authority) return authority;
  return {
    value: {
      owner,
      name,
      ...head.value,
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
  readonly base: string;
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
    base: `${repoBase}/commits/${head}`,
  };
}

export interface PullSummary {
  readonly number?: string;
  readonly headSha: string;
  readonly url?: string;
  readonly state?: string;
  readonly mergedAt?: string;
  readonly mergeCommitSha?: string;
}

export function matchingPulls(rawList: readonly unknown[], head: string): PullSummary[] {
  const want = head.toLowerCase();
  const out: PullSummary[] = [];
  for (const item of rawList) {
    if (!isRec(item)) continue;
    const prHead = item["head"];
    if (!isRec(prHead)) continue;
    const sha = nonEmpty(prHead["sha"]);
    if (sha === undefined || !sha.toLowerCase().startsWith(want)) continue;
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
    });
  }
  return out;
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

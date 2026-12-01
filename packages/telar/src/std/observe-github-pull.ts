import { formatIsoUtc, parseIsoUtc } from "../iso.js";
import {
  defineObserver,
  ObserverError,
  type Evidence,
  type EvidenceRef,
  type Observed,
  type Observer,
} from "../observer.js";
import type { StandardSchema } from "../standard-schema.js";
import {
  getGithubJsonArray,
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

/** One GitHub repo pull-request configuration. */
export type GithubPullEntry = GithubRepoEntry;

/** Direct GitHub repo config or a table keyed by the check's `repo`. */
export type GithubPullParams = GithubRepoParams<GithubPullEntry>;

export const GITHUB_PULL_OBSERVER_ID = "telar.std/observe/github-pull/1";

interface PullSummary {
  readonly number?: string;
  readonly url?: string;
  readonly state?: string;
  readonly mergedAt?: string;
  readonly mergeCommitSha?: string;
}

function parseEntry(raw: unknown, path: readonly string[]): Parsed<GithubPullEntry> {
  return parseGithubRepoEntry(raw, path, "github-pull");
}

const params: StandardSchema<GithubPullParams> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (raw) => parseGithubRepoParams(raw, "github-pull", parseEntry),
  },
};

function matchingPulls(rawList: readonly unknown[], head: string): PullSummary[] {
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
      ...(number !== undefined ? { number } : {}),
      ...(url !== undefined ? { url } : {}),
      ...(state !== undefined ? { state } : {}),
      ...(mergedAt !== undefined ? { mergedAt } : {}),
      ...(mergeCommitSha !== undefined ? { mergeCommitSha } : {}),
    });
  }
  return out;
}

function pullRef(pr: PullSummary): EvidenceRef | undefined {
  if (pr.number === undefined && pr.url === undefined) return undefined;
  return {
    kind: "pull-request",
    ...(pr.number !== undefined ? { id: pr.number } : {}),
    ...(pr.url !== undefined ? { url: pr.url } : {}),
  };
}

function mergedEvidence(pr: PullSummary): Evidence | undefined {
  const refs: EvidenceRef[] = [];
  const prRef = pullRef(pr);
  if (prRef !== undefined) refs.push(prRef);
  if (pr.mergeCommitSha !== undefined) refs.push({ kind: "commit", id: pr.mergeCommitSha });
  const mergedMs = pr.mergedAt !== undefined ? parseIsoUtc(pr.mergedAt) : undefined;
  const at = mergedMs !== undefined ? formatIsoUtc(mergedMs) : undefined;
  if (at === undefined && refs.length === 0) return undefined;
  return {
    ...(at !== undefined ? { at } : {}),
    ...(refs.length > 0 ? { refs } : {}),
  };
}

function closedEvidence(pulls: readonly PullSummary[]): Evidence | undefined {
  const refs: EvidenceRef[] = [];
  const seen = new Set<string>();
  for (const pr of pulls) {
    const ref = pullRef(pr);
    if (ref === undefined) continue;
    const key = `${ref.id ?? ""}\0${ref.url ?? ""}`;
    if (seen.has(key)) continue;
    seen.add(key);
    refs.push(ref);
  }
  return refs.length > 0 ? { refs } : undefined;
}

/**
 * std's github-pull observer, written on the public SDK over `powers.network`.
 * Reads pull requests for a commit SHA and observes whether a PR with that head merged.
 */
export const githubPullObserver: Observer<typeof GITHUB_PULL_OBSERVER_ID, GithubPullParams> =
  defineObserver({
    id: GITHUB_PULL_OBSERVER_ID,
    params,
    observe: ({ args, params: p }, powers): Observed => {
      const { entry, head, base } = resolveGithubCommitTarget(p, args);
      const list = getGithubJsonArray(powers, `${base}/pulls`, (status) => {
        if (status === 422) {
          throw new ObserverError(
            "GITHUB_UNKNOWN_COMMIT",
            `head ${head} is not in ${entry.owner}/${entry.name}; push it or check the repo`,
          );
        }
      });
      const pulls = matchingPulls(list, head);
      const merged = pulls.find((pr) => pr.mergedAt !== undefined);
      if (merged !== undefined) {
        const evidence = mergedEvidence(merged);
        return evidence === undefined ? { ok: true } : { ok: true, evidence };
      }
      if (pulls.some((pr) => pr.state === "open")) return { ok: null };
      const closed = pulls.filter((pr) => pr.state === "closed");
      if (closed.length === 0) return { ok: null };
      const evidence = closedEvidence(closed);
      return evidence === undefined ? { ok: false } : { ok: false, evidence };
    },
  });

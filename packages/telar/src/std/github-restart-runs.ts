import { ObserverError } from "../observer.js";
import { ActionError, defineAction, type RunnableAction } from "../pieces.js";
import type { WorldHttpMethod, WorldNetworkResponse, WorldPowers } from "../powers.js";
import { contract, t, type OptionalType, type StructContract, type TypeDef } from "../schema.js";
import { getGithubJsonObject, isRec, nonEmpty, parseIsoMs } from "./github-api.js";
import { readUnstartedGroups, withinRetries, type UnstartedGroup } from "./github-runs.js";
import { mergedPullAt, type GithubChecksAt } from "./observe-github-checks.js";

export const GITHUB_RESTART_RUNS_ACTION_ID = "telar.std/action/github-restart-runs/1";

/**
 * Where the GitHub API is, which workflows (by name or path) are never restarted, and the retry
 * budget per workflow: the same `exclude` and `startupRetries` the step's github-unstarted check uses.
 */
export interface GithubRestartRunsParams {
  readonly apiScheme?: "http" | "https";
  readonly apiAuthority?: string;
  readonly exclude?: readonly string[];
  readonly startupRetries?: number;
}

/** How one owed workflow was restarted: its run rerun, or its pull request closed and reopened. */
export interface RestartedRun {
  readonly runId: string;
  readonly how: "rerun" | "reopen";
  readonly pull?: string;
}

type RestartIn = {
  readonly repo: TypeDef<string>;
  readonly head: TypeDef<string>;
  readonly at: OptionalType<TypeDef<GithubChecksAt>>;
  readonly after: OptionalType<TypeDef<string>>;
};
type RestartOut = { readonly restarted: TypeDef<readonly RestartedRun[]> };

export type GithubRestartRunsAction = RunnableAction<
  typeof GITHUB_RESTART_RUNS_ACTION_ID,
  StructContract<string, RestartIn>,
  StructContract<string, RestartOut>
>;

const REFUSED_RERUN = new Set([403, 422]);
const REPO_RE = /^[^\s/?#]+\/[^\s/?#]+$/;
const HEX_SHA_RE = /^[0-9a-fA-F]+$/;

function paramIssues(p: GithubRestartRunsParams): readonly string[] {
  const issues: string[] = [];
  if (p.apiScheme !== undefined && p.apiScheme !== "http" && p.apiScheme !== "https") {
    issues.push('apiScheme must be "http" or "https"');
  }
  if (
    p.apiAuthority !== undefined &&
    (typeof p.apiAuthority !== "string" || p.apiAuthority === "")
  ) {
    issues.push("apiAuthority must be a non-empty string");
  }
  const retries: unknown = p.startupRetries;
  if (
    retries !== undefined &&
    (typeof retries !== "number" || !Number.isSafeInteger(retries) || retries < 0)
  ) {
    issues.push("startupRetries must be a non-negative safe integer");
  }
  const exclude: unknown = p.exclude;
  if (
    exclude !== undefined &&
    (!Array.isArray(exclude) || !exclude.every((item) => typeof item === "string" && item !== ""))
  ) {
    issues.push("exclude must be a list of non-empty strings");
  }
  return issues;
}

function repoBaseOf(p: GithubRestartRunsParams, repo: string): string {
  if (!REPO_RE.test(repo)) {
    throw new ActionError(
      "INVALID_INPUT",
      `repo must be "owner/name", got ${JSON.stringify(repo)}`,
    );
  }
  return `${p.apiScheme ?? "https"}://${p.apiAuthority ?? "api.github.com"}/repos/${repo}`;
}

function send(
  powers: WorldPowers,
  method: WorldHttpMethod,
  url: string,
  body?: unknown,
): WorldNetworkResponse {
  return powers.network({
    url,
    method,
    headers: {
      Accept: "application/vnd.github+json",
      "User-Agent": "telar-std",
      ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
    },
    ...(body !== undefined ? { body: JSON.stringify(body) } : {}),
  });
}

function apiError(what: string, resp: WorldNetworkResponse): ActionError {
  return new ActionError(
    "GITHUB_API_ERROR",
    `${what} failed (status ${String(resp.status)}): ${resp.body}`,
  );
}

function ok(resp: WorldNetworkResponse): boolean {
  return resp.status >= 200 && resp.status < 300;
}

function refuse(group: UnstartedGroup, why: string): ActionError {
  return new ActionError(
    "PULL_REQUEST_UNRESOLVED",
    `GitHub refused the rerun of workflow run ${group.runId} and ${why}; no pull request was touched`,
  );
}

function pullToReopen(
  powers: WorldPowers,
  repoBase: string,
  sha: string,
  group: UnstartedGroup,
): string {
  const [pull, ...others] = group.pulls;
  if (pull === undefined) throw refuse(group, "the run names no pull request");
  if (others.length > 0) {
    throw refuse(group, `the run names pull requests ${group.pulls.join(", ")}`);
  }
  const detail = getGithubJsonObject(powers, `${repoBase}/pulls/${pull}`);
  const head = detail["head"];
  const headSha = isRec(head) ? nonEmpty(head["sha"]) : undefined;
  if (detail["state"] !== "open" || headSha?.toLowerCase() !== sha.toLowerCase()) {
    throw refuse(group, `pull request ${pull} is not open at ${sha}`);
  }
  return pull;
}

function reopenPull(powers: WorldPowers, repoBase: string, pull: string): void {
  for (const state of ["closed", "open"]) {
    const resp = send(powers, "PATCH", `${repoBase}/pulls/${pull}`, { state });
    if (!ok(resp)) throw apiError(`setting pull request ${pull} ${state}`, resp);
  }
}

function rerun(powers: WorldPowers, repoBase: string, group: UnstartedGroup): boolean {
  const resp = send(powers, "POST", `${repoBase}/actions/runs/${group.runId}/rerun`);
  if (ok(resp)) return true;
  if (!REFUSED_RERUN.has(resp.status) || !group.event.startsWith("pull_request")) {
    throw apiError(`rerunning workflow run ${group.runId}`, resp);
  }
  return false;
}

function restartGroups(
  powers: WorldPowers,
  repoBase: string,
  sha: string,
  groups: readonly UnstartedGroup[],
): readonly RestartedRun[] {
  const refused = groups.filter((group) => !rerun(powers, repoBase, group));
  const pulls = new Map(
    refused.map((group) => [group.runId, pullToReopen(powers, repoBase, sha, group)]),
  );
  for (const pull of new Set(pulls.values())) reopenPull(powers, repoBase, pull);
  return groups.map((group): RestartedRun => {
    const pull = pulls.get(group.runId);
    return pull === undefined
      ? { runId: group.runId, how: "rerun" }
      : { runId: group.runId, how: "reopen", pull };
  });
}

interface RestartTarget {
  readonly repo: string;
  readonly head: string;
  readonly at?: GithubChecksAt | undefined;
  readonly after?: string | undefined;
}

function afterMsOf(after: string | undefined): number | undefined {
  if (after === undefined || after === "") return undefined;
  const ms = parseIsoMs(after);
  if (ms === undefined) {
    throw new ActionError("INVALID_INPUT", `invalid ISO-8601 timestamp for "after": ${after}`);
  }
  return ms;
}

function restartUnstarted(
  powers: WorldPowers,
  p: GithubRestartRunsParams,
  target: RestartTarget,
): readonly RestartedRun[] {
  const repoBase = repoBaseOf(p, target.repo);
  if (!HEX_SHA_RE.test(target.head)) {
    throw new ActionError("INVALID_INPUT", `invalid commit sha ${JSON.stringify(target.head)}`);
  }
  const sha =
    target.at === "merge-commit"
      ? mergedPullAt(powers, `${repoBase}/commits/${target.head}`, target.head, undefined)
          ?.mergeCommitSha
      : target.head;
  if (sha === undefined) return [];
  const retries = p.startupRetries ?? 1;
  const owed = readUnstartedGroups(powers, repoBase, sha, {
    exclude: p.exclude,
    afterMs: afterMsOf(target.after),
  }).filter((group) => withinRetries(group, retries));
  return restartGroups(powers, repoBase, sha, owed);
}

/**
 * std's github-restart-runs action. It restarts exactly the workflows github-unstarted owes a
 * restart at `head` (`repo` is `owner/name`): their latest run never started, at most
 * `startupRetries` times (default 1), and not at or before `after`. It reruns the run, or, when
 * GitHub refuses the rerun of a `pull_request` run, closes and reopens the one open pull request the
 * run names, refusing with `PULL_REQUEST_UNRESOLVED` when there is not exactly one.
 */
export function githubRestartRuns(params: GithubRestartRunsParams = {}): GithubRestartRunsAction {
  const issues = paramIssues(params);
  if (issues.length > 0) {
    throw new ActionError("INVALID_ACTION", `github-restart-runs params: ${issues.join("; ")}`);
  }
  return defineAction({
    id: GITHUB_RESTART_RUNS_ACTION_ID,
    input: contract("std-github-restart-runs-in", {
      repo: t.string({ nonEmpty: true }),
      head: t.string({ nonEmpty: true }),
      at: t.optional(t.enum(["head", "merge-commit"])),
      after: t.optional(t.string()),
    }),
    output: contract("std-github-restart-runs-out", {
      restarted: t.array(
        t.struct({
          runId: t.string(),
          how: t.enum(["rerun", "reopen"]),
          pull: t.optional(t.string()),
        }),
      ),
    }),
    run: (input, powers) => {
      try {
        return { restarted: restartUnstarted(powers, params, input) };
      } catch (err) {
        if (err instanceof ObserverError) throw new ActionError(err.code, err.message);
        throw err;
      }
    },
  });
}

import { ObserverError } from "../observer.js";
import { ActionError, defineAction, type RunnableAction } from "../pieces.js";
import type { WorldHttpMethod, WorldNetworkResponse, WorldPowers } from "../powers.js";
import { contract, t, type OptionalType, type StructContract, type TypeDef } from "../schema.js";
import { fetchCommitPulls, matchingPulls } from "./github-api.js";
import { readUnstartedGroups, type UnstartedGroup } from "./github-runs.js";
import { mergedPullAt, type GithubChecksAt } from "./observe-github-checks.js";

export const GITHUB_RESTART_RUNS_ACTION_ID = "telar.std/action/github-restart-runs/1";

/** Where the GitHub API is, and which workflows, by name or path, are never restarted. */
export interface GithubRestartRunsParams {
  readonly apiScheme?: "http" | "https";
  readonly apiAuthority?: string;
  readonly exclude?: readonly string[];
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

function openPullAt(powers: WorldPowers, repoBase: string, sha: string): string {
  const pulls = matchingPulls(fetchCommitPulls(powers, `${repoBase}/commits/${sha}`), sha);
  const open = pulls.find((pr) => pr.state === "open" && pr.number !== undefined);
  if (open?.number === undefined) {
    throw new ActionError(
      "GITHUB_API_ERROR",
      `GitHub refused the rerun and no open pull request has head ${sha}`,
    );
  }
  return open.number;
}

function reopenPull(powers: WorldPowers, repoBase: string, pull: string): void {
  for (const state of ["closed", "open"]) {
    const resp = send(powers, "PATCH", `${repoBase}/pulls/${pull}`, { state });
    if (!ok(resp)) throw apiError(`setting pull request ${pull} ${state}`, resp);
  }
}

function restartGroup(
  powers: WorldPowers,
  repoBase: string,
  sha: string,
  group: UnstartedGroup,
  reopened: Map<string, string>,
): RestartedRun {
  const resp = send(powers, "POST", `${repoBase}/actions/runs/${group.runId}/rerun`);
  if (ok(resp)) return { runId: group.runId, how: "rerun" };
  if (!REFUSED_RERUN.has(resp.status) || !group.event.startsWith("pull_request")) {
    throw apiError(`rerunning workflow run ${group.runId}`, resp);
  }
  const done = reopened.get(sha);
  if (done !== undefined) return { runId: group.runId, how: "reopen", pull: done };
  const pull = openPullAt(powers, repoBase, sha);
  reopenPull(powers, repoBase, pull);
  reopened.set(sha, pull);
  return { runId: group.runId, how: "reopen", pull };
}

interface RestartTarget {
  readonly repo: string;
  readonly head: string;
  readonly at?: GithubChecksAt | undefined;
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
  const reopened = new Map<string, string>();
  return readUnstartedGroups(powers, repoBase, sha, p.exclude).map((group) =>
    restartGroup(powers, repoBase, sha, group, reopened),
  );
}

/**
 * std's github-restart-runs action. For each workflow whose latest run at `head` (`repo` is
 * `owner/name`) never started, it reruns the run, or, when GitHub refuses the rerun of a
 * `pull_request` run, closes and reopens the open pull request with that head. A step gates it on
 * github-unstarted, which owes a restart only within `startupRetries`. Once restarted, the latest
 * run has started, so a second call returns `restarted: []`.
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

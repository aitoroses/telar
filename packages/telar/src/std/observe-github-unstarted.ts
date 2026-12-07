import { defineObserver, type Observed, type Observer } from "../observer.js";
import type { WorldPowers } from "../powers.js";
import { resolveGithubCommitTarget } from "./github-api.js";
import { readUnstartedGroups, withinRetries, type UnstartedGroup } from "./github-runs.js";
import {
  githubChecksParams,
  mergedPullAt,
  resolveAfterMs,
  resolveAt,
  resolveStartupRetries,
  type GithubChecksParams,
} from "./observe-github-checks.js";

export const GITHUB_UNSTARTED_OBSERVER_ID = "telar.std/observe/github-unstarted/1";

/**
 * The workflows a restart is owed for: their latest run at the observed commit never started,
 * at most `startupRetries` times. The commit is the head, or with `at: "merge-commit"` the merge
 * commit of the merged PR with that head, as github-checks reads it.
 */
function readOwedRestarts(
  powers: WorldPowers,
  p: GithubChecksParams,
  args: Readonly<Record<string, unknown>>,
): readonly UnstartedGroup[] {
  const { entry, head, repoBase, commitUrl } = resolveGithubCommitTarget(p, args);
  const sha =
    resolveAt(entry, p, args) === "merge-commit"
      ? mergedPullAt(powers, commitUrl, head, entry.base)?.mergeCommitSha
      : head;
  if (sha === undefined) return [];
  const retries = resolveStartupRetries(entry, p);
  return readUnstartedGroups(powers, repoBase, sha, {
    exclude: entry.exclude,
    afterMs: resolveAfterMs(entry, p, args),
  }).filter((group) => withinRetries(group, retries));
}

/**
 * std's github-unstarted observer, with github-checks' params. `ok: true` with the unstarted runs
 * as refs when a restart is owed (see {@link readOwedRestarts}); `ok: null` otherwise.
 */
export const githubUnstartedObserver: Observer<
  typeof GITHUB_UNSTARTED_OBSERVER_ID,
  GithubChecksParams
> = defineObserver({
  id: GITHUB_UNSTARTED_OBSERVER_ID,
  params: githubChecksParams,
  observe: ({ args, params: p }, powers): Observed => {
    const owed = readOwedRestarts(powers, p, args);
    if (owed.length === 0) return { ok: null };
    return { ok: true, evidence: { refs: owed.flatMap((group) => group.refs) } };
  },
});

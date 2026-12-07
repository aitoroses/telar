import type { EvidenceRef } from "../observer.js";
import type { WorldPowers } from "../powers.js";
import {
  compareOptionalUnsignedInt,
  fetchAllPages,
  getGithubJsonObject,
  isFullSha,
  isRec,
  jsonId,
  nonEmpty,
  parseNumericId,
} from "./github-api.js";

/** The latest run of one workflow and event at a head that never started, and how often that happened. */
export interface UnstartedGroup {
  readonly runId: string;
  readonly event: string;
  readonly count: number;
  readonly refs: readonly EvidenceRef[];
}

interface WorkflowRun {
  readonly id: string;
  readonly event: string;
  readonly attempt: number;
  readonly unstarted: boolean;
  readonly url?: string;
}

function isUnstarted(item: Readonly<Record<string, unknown>>): boolean {
  const conclusion = item["conclusion"];
  return (
    conclusion === "startup_failure" ||
    conclusion === "action_required" ||
    item["status"] === "action_required"
  );
}

function parseRun(
  item: unknown,
  sha: string,
  exclude: ReadonlySet<string>,
): { readonly key: string; readonly run: WorkflowRun } | undefined {
  if (!isRec(item)) return undefined;
  const headSha = nonEmpty(item["head_sha"]);
  if (headSha === undefined || headSha.toLowerCase() !== sha.toLowerCase()) return undefined;
  const name = nonEmpty(item["name"]);
  const path = nonEmpty(item["path"]);
  if ((name !== undefined && exclude.has(name)) || (path !== undefined && exclude.has(path))) {
    return undefined;
  }
  const id = parseNumericId(item["id"]);
  if (id === undefined) return undefined;
  const event = nonEmpty(item["event"]) ?? "";
  const rawAttempt = item["run_attempt"];
  const attempt =
    typeof rawAttempt === "number" && Number.isSafeInteger(rawAttempt) && rawAttempt > 1
      ? rawAttempt
      : 1;
  const url = nonEmpty(item["html_url"]);
  return {
    key: `${jsonId(item["workflow_id"]) ?? name ?? path ?? id}\0${event}`,
    run: {
      id,
      event,
      attempt,
      unstarted: isUnstarted(item),
      ...(url !== undefined ? { url } : {}),
    },
  };
}

function runRef(run: WorkflowRun): EvidenceRef {
  return { kind: "workflow-run", id: run.id, ...(run.url !== undefined ? { url: run.url } : {}) };
}

function earlierUnstartedAttempts(
  powers: WorldPowers,
  repoBase: string,
  run: WorkflowRun,
): readonly EvidenceRef[] {
  const refs: EvidenceRef[] = [];
  for (let attempt = 1; attempt < run.attempt; attempt++) {
    const doc = getGithubJsonObject(
      powers,
      `${repoBase}/actions/runs/${run.id}/attempts/${String(attempt)}`,
    );
    if (!isUnstarted(doc)) continue;
    const suffix = `/attempts/${String(attempt)}`;
    refs.push({
      kind: "workflow-run",
      id: `${run.id}${suffix}`,
      ...(run.url !== undefined ? { url: `${run.url}${suffix}` } : {}),
    });
  }
  return refs;
}

function unstartedGroup(
  powers: WorldPowers,
  repoBase: string,
  runs: readonly WorkflowRun[],
): UnstartedGroup | undefined {
  const ordered = runs.toSorted((a, b) => compareOptionalUnsignedInt(a.id, b.id));
  const latest = ordered[ordered.length - 1];
  if (latest === undefined || !latest.unstarted) return undefined;
  const refs: EvidenceRef[] = [];
  for (const run of ordered) {
    refs.push(...earlierUnstartedAttempts(powers, repoBase, run));
    if (run.unstarted) refs.push(runRef(run));
  }
  return { runId: latest.id, event: latest.event, count: refs.length, refs };
}

/**
 * The workflows whose latest run at `sha` never started (`startup_failure` or `action_required`),
 * grouped by workflow and event, each with every unstarted run and earlier attempt as a ref.
 * Reads `GET /actions/runs?head_sha=`; a short sha reads nothing.
 */
export function readUnstartedGroups(
  powers: WorldPowers,
  repoBase: string,
  sha: string,
  exclude: readonly string[] = [],
): readonly UnstartedGroup[] {
  if (!isFullSha(sha)) return [];
  const items = fetchAllPages(powers, {
    endpoint: "actions/runs",
    listKey: "workflow_runs",
    itemLabel: "workflow runs",
    pageUrl: (query) => `${repoBase}/actions/runs?head_sha=${sha}&${query}`,
  });
  const skip = new Set(exclude);
  const groups = new Map<string, WorkflowRun[]>();
  for (const item of items) {
    const parsed = parseRun(item, sha, skip);
    if (parsed === undefined) continue;
    const group = groups.get(parsed.key);
    if (group === undefined) groups.set(parsed.key, [parsed.run]);
    else group.push(parsed.run);
  }
  const out: UnstartedGroup[] = [];
  for (const runs of groups.values()) {
    const group = unstartedGroup(powers, repoBase, runs);
    if (group !== undefined) out.push(group);
  }
  return out;
}

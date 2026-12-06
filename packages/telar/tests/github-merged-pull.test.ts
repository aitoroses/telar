import { describe, expect, it } from "vitest";
import { fakeFiles, fakeRead, type WorldPowers } from "../src/spec.js";
import { githubChecksObserver, githubPullObserver } from "../src/std.js";

const head = "abc1234";
const olderMerge = "a".repeat(40);
const newerMerge = "b".repeat(40);
const pullsPath = `/repos/acme/api/commits/${head}/pulls`;

const merged = (number: number, mergedAt: string, sha: string) => ({
  number,
  state: "closed",
  head: { sha: `${head}deadbeef` },
  base: { ref: "main" },
  html_url: `https://github.com/acme/api/pull/${String(number)}`,
  merged_at: mergedAt,
  merge_commit_sha: sha,
});

const otherOpen = Array.from({ length: 99 }, (_, i) => ({
  number: 100 + i,
  state: "open",
  head: { sha: "f".repeat(40) },
  base: { ref: "main" },
}));
const pageOne = [...otherOpen, merged(10, "2026-12-01T10:00:00Z", olderMerge)];
const pageTwo = [merged(11, "2026-12-02T10:00:00Z", newerMerge)];

const checksAt = (sha: string): Readonly<Record<string, unknown>> => ({
  [`/repos/acme/api/commits/${sha}/check-runs?per_page=100&page=1`]: {
    check_runs: [{ id: 1, name: "build", status: "completed", conclusion: "success" }],
  },
  [`/repos/acme/api/commits/${sha}/status?per_page=100&page=1`]: { statuses: [] },
});

const responses: Readonly<Record<string, unknown>> = {
  [pullsPath]: pageOne,
  [`${pullsPath}?per_page=100&page=1`]: pageOne,
  [`${pullsPath}?per_page=100&page=2`]: pageTwo,
  ...checksAt(olderMerge),
  ...checksAt(newerMerge),
};

const world: WorldPowers = {
  roots: {},
  files: fakeFiles(),
  read: fakeRead(),
  process: () => {
    throw new Error("unexpected process call");
  },
  network: (req) => {
    const url = new URL(req.url);
    const body = responses[`${url.pathname}${url.search}`];
    if (body === undefined) throw new Error(`no stub for ${url.pathname}${url.search}`);
    return {
      status: 200,
      headers: { "content-type": "application/json" },
      body: JSON.stringify(body),
      startedAt: "2026-12-03T10:00:00Z",
      endedAt: "2026-12-03T10:00:01Z",
    };
  },
};

const newerPull = {
  kind: "pull-request",
  id: "11",
  url: "https://github.com/acme/api/pull/11",
};

describe("github-pull and github-checks select the same merged pull", () => {
  it.each([{ base: "main" }, {}])(
    "picks the newer merge on page 2 of a head merged twice (%o)",
    (base) => {
      const entry = { owner: "acme", name: "api", ...base };
      const pull = githubPullObserver.dispatch(
        { check: "github.merged", args: { head }, params: entry },
        world,
      );
      expect(pull.ok).toBe(true);
      expect(pull.evidence?.refs).toEqual([newerPull, { kind: "commit", id: newerMerge }]);

      const checks = githubChecksObserver.dispatch(
        {
          check: "ci.green",
          args: { head },
          params: { ...entry, required: ["build"], at: "merge-commit" },
        },
        world,
      );
      expect(checks.ok).toBe(true);
      expect(checks.evidence?.refs?.slice(0, 2)).toEqual([
        { kind: "commit", id: newerMerge },
        newerPull,
      ]);
    },
  );
});

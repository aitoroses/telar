import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { checkObserver } from "../src/contract.js";
import {
  ObserverError,
  defineObserver,
  fakeFiles,
  fakeRead,
  type AnyObserver,
  type WorldNetworkRequest,
  type WorldPowers,
} from "../src/spec.js";
import { githubChecksObserver, httpStatusObserver, type GithubChecksParams } from "../src/std.js";
import { mainMerge, releaseMerge, releasePull, twoPulls } from "./github-two-pulls.js";

interface Stub {
  readonly path: string;
  readonly status: number;
  readonly body: unknown;
}

interface FixtureCase {
  readonly check: string;
  readonly args: Readonly<Record<string, unknown>>;
  readonly network: readonly Stub[];
  readonly ok: boolean | null;
  readonly evidence?: unknown;
}

interface FixtureSuite {
  readonly observer: string;
  readonly params: Readonly<Record<string, unknown>>;
  readonly cases: readonly FixtureCase[];
}

function resolveCheckRefs(raw: unknown, args: Readonly<Record<string, unknown>>): unknown {
  if (Array.isArray(raw)) return raw.map((item) => resolveCheckRefs(item, args));
  if (typeof raw === "object" && raw !== null) {
    const entries = Object.entries(raw);
    if (entries.length === 1 && entries[0]?.[0] === "$check" && typeof entries[0][1] === "string") {
      return args[entries[0][1]];
    }
    const out: Record<string, unknown> = {};
    for (const [k, v] of entries) out[k] = resolveCheckRefs(v, args);
    return out;
  }
  return raw;
}

function netWorld(stubs: readonly Stub[], seen: WorldNetworkRequest[] = []): WorldPowers {
  return {
    roots: {},
    files: fakeFiles(),
    read: fakeRead(),
    process: () => {
      throw new Error("unexpected process call");
    },
    network: (req) => {
      seen.push(req);
      const url = new URL(req.url);
      const fullPath = `${url.pathname}${url.search}`;
      const hit =
        stubs.find((s) => s.path === fullPath) ??
        stubs.find((s) => !s.path.includes("?") && s.path === url.pathname);
      if (hit === undefined) throw new Error(`no stub for ${fullPath}`);
      return {
        status: hit.status,
        headers: { "content-type": "application/json" },
        body: typeof hit.body === "string" ? hit.body : JSON.stringify(hit.body),
        startedAt: "2026-11-30T10:00:00Z",
        endedAt: "2026-11-30T10:00:01Z",
      };
    },
  };
}

function loadFixtures(): readonly FixtureSuite[] {
  const raw: unknown = JSON.parse(
    readFileSync(
      resolve(import.meta.dirname, "../../../docs/design/observers/std-http.json"),
      "utf8",
    ),
  );
  if (!Array.isArray(raw)) throw new Error("std-http.json must be an array");
  return raw as readonly FixtureSuite[];
}

function dispatchChecks(
  params: GithubChecksParams,
  checkRuns: readonly Record<string, unknown>[],
  statuses: readonly Record<string, unknown>[] = [],
  args: Readonly<Record<string, unknown>> = { head: "abc1234" },
) {
  return githubChecksObserver.dispatch(
    { check: "ci.green", args, params },
    netWorld([
      {
        path: "/repos/acme/api/commits/abc1234/check-runs",
        status: 200,
        body: { check_runs: checkRuns },
      },
      {
        path: "/repos/acme/api/commits/abc1234/status",
        status: 200,
        body: { statuses },
      },
    ]),
  );
}

function observeCheckRuns(checkRuns: readonly Record<string, unknown>[]) {
  return githubChecksObserver.observe(
    {
      check: "ci.green",
      args: { head: "abc1234" },
      params: { owner: "acme", name: "api", required: ["build", "test"] },
    },
    netWorld([
      {
        path: "/repos/acme/api/commits/abc1234/check-runs",
        status: 200,
        body: { check_runs: checkRuns },
      },
      {
        path: "/repos/acme/api/commits/abc1234/status",
        status: 200,
        body: { statuses: [] },
      },
    ]),
  );
}

function makeStatusesPage(page: number, count: number, totalCount?: number): Stub {
  return {
    path: `/repos/acme/api/commits/abc1234/status?per_page=100&page=${String(page)}`,
    status: 200,
    body: {
      ...(totalCount !== undefined ? { total_count: totalCount } : {}),
      statuses: Array.from({ length: count }, (_, idx) => ({
        id: page * 1000 + idx,
        context: `ci/s-${String(page)}-${String(idx)}`,
        state: "success",
      })),
    },
  };
}

function makeCheckRunsPage(page: number, totalCount?: number): Stub {
  return {
    path: `/repos/acme/api/commits/abc1234/check-runs?per_page=100&page=${String(page)}`,
    status: 200,
    body: {
      ...(totalCount !== undefined ? { total_count: totalCount } : {}),
      check_runs: Array.from({ length: 100 }, (_, idx) => ({
        id: page * 1000 + idx,
        name: page === 1 && idx === 0 ? "build" : `job-${String(page)}-${String(idx)}`,
        status: "completed",
        conclusion: "success",
      })),
    },
  };
}

function dispatchCheckRunsWithAfter(
  checkRuns: readonly Record<string, unknown>[],
  afterParam?: string,
  afterArg?: unknown,
) {
  return githubChecksObserver.dispatch(
    {
      check: "ci.green",
      args: {
        repo: "api",
        head: "abc1234",
        ...(afterArg !== undefined ? { after: afterArg } : {}),
      },
      params: {
        repo: "api",
        head: "abc1234",
        ...(afterParam !== undefined ? { after: afterParam } : {}),
        byRepo: { api: { owner: "acme", name: "api", required: ["build", "test"] } },
      },
    },
    netWorld([
      {
        path: "/repos/acme/api/commits/abc1234/check-runs",
        status: 200,
        body: { check_runs: checkRuns },
      },
      {
        path: "/repos/acme/api/commits/abc1234/status",
        status: 200,
        body: { statuses: [] },
      },
    ]),
  );
}

function observeStatusesWithAfter(
  statuses: readonly Record<string, unknown>[],
  afterValue?: unknown,
) {
  return githubChecksObserver.observe(
    {
      check: "ci.green",
      args: { head: "abc1234", ...(afterValue !== undefined ? { after: afterValue } : {}) },
      params: { owner: "acme", name: "api", required: ["lint"] },
    },
    netWorld([
      {
        path: "/repos/acme/api/commits/abc1234/check-runs",
        status: 200,
        body: { check_runs: [] },
      },
      {
        path: "/repos/acme/api/commits/abc1234/status",
        status: 200,
        body: { statuses },
      },
    ]),
  );
}

function expectObserverErrorCode(fn: () => unknown, code: string): void {
  let caught: unknown;
  try {
    fn();
  } catch (err) {
    caught = err;
  }
  if (!(caught instanceof ObserverError)) {
    expect.unreachable(`expected ObserverError(${code}), got ${String(caught)}`);
  }
  expect(caught.code).toBe(code);
}

const checkStubsAt = (sha: string, conclusion: string): readonly Stub[] => [
  {
    path: `/repos/acme/api/commits/${sha}/check-runs`,
    status: 200,
    body: {
      check_runs: [
        {
          id: sha === "abc1234" ? 1 : 2,
          name: "build",
          status: "completed",
          conclusion,
          html_url: `https://github.com/acme/api/runs/${sha}`,
        },
      ],
    },
  },
  { path: `/repos/acme/api/commits/${sha}/status`, status: 200, body: { statuses: [] } },
];
const pullsStub = (list: readonly Record<string, unknown>[]): Stub => ({
  path: "/repos/acme/api/commits/abc1234/pulls",
  status: 200,
  body: list,
});
const associatedPullsPath = (page: number) =>
  `/repos/acme/api/commits/abc1234/pulls?per_page=100&page=${String(page)}`;
const mergedPull = (number: number, sha: string, mergedAt: string) => ({
  number,
  state: "closed",
  head: { sha: "abc1234deadbeef" },
  html_url: `https://github.com/acme/api/pull/${String(number)}`,
  merged_at: mergedAt,
  merge_commit_sha: sha,
});

const fixtures = loadFixtures();

describe("std HTTP observers (github-checks and http-status)", () => {
  it("passes checkObserver and exact evidence parity for every case in std-http.json", () => {
    const byId = new Map<string, AnyObserver>([
      [githubChecksObserver.id, githubChecksObserver],
      [httpStatusObserver.id, httpStatusObserver],
    ]);
    expect(fixtures.length).toBe(3);
    for (const suite of fixtures) {
      const obs = byId.get(suite.observer);
      if (obs === undefined) expect.unreachable(`unknown fixture observer ${suite.observer}`);
      for (const c of suite.cases) {
        const params = resolveCheckRefs(suite.params, c.args);
        const powers = netWorld(c.network);
        expect(
          checkObserver(obs, {
            params,
            cases: [{ check: c.check, args: c.args, powers, ok: c.ok }],
          }),
        ).toEqual([]);
        const observed = obs.dispatch({ check: c.check, args: c.args, params }, powers);
        expect(observed.ok).toBe(c.ok);
        expect(observed.evidence).toEqual(c.evidence);
      }
    }
  });

  it("refuses invalid params at their paths for both observers", () => {
    expect(
      checkObserver(httpStatusObserver, {
        params: { url: "https://web.example.com/health", expectStatus: 200 },
        invalidParams: [
          { params: { url: "ftp://x", expectStatus: 200 }, path: ["url"] },
          { params: { url: "https://web.example.com", expectStatus: 99 }, path: ["expectStatus"] },
          {
            params: { byProject: { web: { url: "https://x", expectStatus: "200" } } },
            path: ["byProject", "web", "expectStatus"],
          },
          {
            params: { url: "https://web.example.com/health", expectStatus: 200, secretRef: "raw" },
            path: ["secretRef"],
          },
        ],
        cases: [
          {
            check: "health",
            args: {},
            powers: netWorld([{ path: "/health", status: 200, body: "ok" }]),
            ok: true,
          },
        ],
      }),
    ).toEqual([]);

    expect(
      checkObserver(githubChecksObserver, {
        params: { owner: "acme", name: "api", required: ["build"], head: "abc1234" },
        invalidParams: [
          { params: { owner: "", name: "api", required: ["build"] }, path: ["owner"] },
          { params: { owner: "acme", name: "api", required: [] }, path: ["required"] },
          {
            params: { owner: "acme", name: "api", required: ["build"], apiScheme: "ftp" },
            path: ["apiScheme"],
          },
          {
            params: {
              owner: "acme",
              name: "api",
              required: ["build"],
              after: "2026-11-30T10:15:00",
            },
            path: ["after"],
          },
          {
            params: {
              byRepo: { api: { owner: "acme", name: "api", required: ["build"] } },
              after: "not-a-timestamp",
            },
            path: ["after"],
          },
          {
            params: {
              owner: "acme",
              name: "api",
              required: ["build"],
              failOnMergeConflict: "true",
            },
            path: ["failOnMergeConflict"],
          },
          {
            params: {
              byRepo: {
                api: {
                  owner: "acme",
                  name: "api",
                  required: ["build"],
                  failOnMergeConflict: 1,
                },
              },
            },
            path: ["byRepo", "api", "failOnMergeConflict"],
          },
          {
            params: {
              byRepo: { api: { owner: "acme", name: "api", required: ["build"] } },
              failOnMergeConflict: "yes",
            },
            path: ["failOnMergeConflict"],
          },
        ],
        cases: [
          {
            check: "ci.green",
            args: {},
            powers: netWorld([
              {
                path: "/repos/acme/api/commits/abc1234/check-runs",
                status: 200,
                body: {
                  check_runs: [
                    { id: 1, name: "build", status: "completed", conclusion: "success" },
                  ],
                },
              },
              {
                path: "/repos/acme/api/commits/abc1234/status",
                status: 200,
                body: { statuses: [] },
              },
            ]),
            ok: true,
          },
        ],
      }),
    ).toEqual([]);
  });

  it("forwards env bearerSecret on http-status, omits bearerSecret on github-checks, and throws coded ObserverErrors", () => {
    const seen: WorldNetworkRequest[] = [];
    const ghWorld = netWorld(
      [
        {
          path: "/repos/acme/api/commits/deadbeef/check-runs",
          status: 200,
          body: { check_runs: [] },
        },
        {
          path: "/repos/acme/api/commits/deadbeef/status",
          status: 200,
          body: {
            statuses: [
              { id: 9, context: "lint", state: "success", target_url: "https://ci.example/9" },
            ],
          },
        },
      ],
      seen,
    );
    const ghAns = githubChecksObserver.observe(
      {
        check: "ci.green",
        args: { head: "deadbeef" },
        params: { owner: "acme", name: "api", required: ["lint"] },
      },
      ghWorld,
    );
    expect(ghAns).toEqual({
      ok: true,
      evidence: { refs: [{ kind: "check-run", id: "9", url: "https://ci.example/9" }] },
    });
    expect(seen[0]?.bearerSecret).toBeUndefined();

    const httpSeen: WorldNetworkRequest[] = [];
    const httpAns = httpStatusObserver.observe(
      {
        check: "prod.ok",
        args: { head: "abc" },
        params: {
          url: "https://web.example.com/health",
          expectStatus: 200,
          versionField: "meta.sha",
          secretRef: "env:PROBE_KEY",
        },
      },
      netWorld([{ path: "/health", status: 200, body: { meta: { sha: "abc" } } }], httpSeen),
    );
    expect(httpAns.ok).toBe(true);
    expect(httpSeen[0]?.bearerSecret).toBe("env:PROBE_KEY");

    const ghTokenSeen: WorldNetworkRequest[] = [];
    const ghTokenAns = httpStatusObserver.observe(
      {
        check: "gh.ok",
        args: {},
        params: {
          url: "https://api.github.com/repos/acme/api",
          expectStatus: 200,
          secretRef: "github:token",
        },
      },
      netWorld([{ path: "/repos/acme/api", status: 200, body: "{}" }], ghTokenSeen),
    );
    expect(ghTokenAns.ok).toBe(true);
    expect(ghTokenSeen[0]?.bearerSecret).toBe("github:token");
    expect(
      httpStatusObserver.params["~standard"].validate({
        url: "https://api.github.com/repos/acme/api",
        expectStatus: 200,
        secretRef: "github:token",
      }),
    ).toEqual({
      value: {
        url: "https://api.github.com/repos/acme/api",
        expectStatus: 200,
        secretRef: "github:token",
      },
    });
    expect(
      "issues" in
        httpStatusObserver.params["~standard"].validate({
          url: "https://api.github.com/repos/acme/api",
          expectStatus: 200,
          secretRef: "github:other",
        }),
    ).toBe(true);

    expect(() =>
      githubChecksObserver.observe(
        {
          check: "ci.green",
          args: { head: "abc1234" },
          params: { owner: "acme", name: "api", required: ["build"] },
        },
        netWorld([
          { path: "/repos/acme/api/commits/abc1234/check-runs", status: 500, body: "err" },
        ]),
      ),
    ).toThrowError(ObserverError);

    expect(() =>
      httpStatusObserver.observe(
        {
          check: "prod.ok",
          args: { head: "abc" },
          params: { url: "https://web.example.com/health", expectStatus: 200, versionField: "v" },
        },
        netWorld([{ path: "/health", status: 200, body: "not-json" }]),
      ),
    ).toThrowError(ObserverError);

    const swallowsGrant = defineObserver({
      id: "acme/observe/swallow/1",
      params: { "~standard": { version: 1, vendor: "acme", validate: (v) => ({ value: v }) } },
      observe: (_input, powers) => {
        try {
          powers.network({ url: "https://example.test/x" });
          return { ok: true };
        } catch {
          return { ok: false };
        }
      },
    });
    const grantRules = checkObserver(swallowsGrant, {
      params: {},
      cases: [
        {
          check: "c",
          args: {},
          powers: netWorld([{ path: "/x", status: 200, body: "" }]),
          ok: true,
        },
      ],
    }).map((v) => v.rule);
    expect(grantRules).toContain("grant");
  });

  it("uses the latest check-run per name so reruns supersede earlier failures", () => {
    const rerunPassedOldestFirst = observeCheckRuns([
      {
        id: 100,
        name: "build",
        status: "completed",
        conclusion: "success",
        html_url: "https://github.com/acme/api/runs/100",
        started_at: "2026-11-30T10:00:00Z",
        completed_at: "2026-11-30T10:01:00Z",
      },
      {
        id: 101,
        name: "test",
        status: "completed",
        conclusion: "cancelled",
        html_url: "https://github.com/acme/api/runs/101",
        started_at: "2026-11-30T10:00:00Z",
        completed_at: "2026-11-30T10:15:00Z",
      },
      {
        id: 205,
        name: "test",
        status: "completed",
        conclusion: "success",
        html_url: "https://github.com/acme/api/runs/205",
        started_at: "2026-11-30T10:20:00Z",
        completed_at: "2026-11-30T10:22:00Z",
      },
    ]);
    expect(rerunPassedOldestFirst).toEqual({
      ok: true,
      evidence: {
        refs: [
          { kind: "check-run", id: "100", url: "https://github.com/acme/api/runs/100" },
          { kind: "check-run", id: "205", url: "https://github.com/acme/api/runs/205" },
        ],
        durationMs: 1320000,
      },
    });

    const rerunPassedNewestFirst = observeCheckRuns([
      {
        id: 205,
        name: "test",
        status: "completed",
        conclusion: "success",
        html_url: "https://github.com/acme/api/runs/205",
      },
      {
        id: 101,
        name: "test",
        status: "completed",
        conclusion: "failure",
        html_url: "https://github.com/acme/api/runs/101",
      },
      {
        id: 100,
        name: "build",
        status: "completed",
        conclusion: "success",
        html_url: "https://github.com/acme/api/runs/100",
      },
    ]);
    expect(rerunPassedNewestFirst).toEqual({
      ok: true,
      evidence: {
        refs: [
          { kind: "check-run", id: "205", url: "https://github.com/acme/api/runs/205" },
          { kind: "check-run", id: "100", url: "https://github.com/acme/api/runs/100" },
        ],
      },
    });

    const rerunInProgress = observeCheckRuns([
      { id: 100, name: "build", status: "completed", conclusion: "success" },
      { id: 101, name: "test", status: "completed", conclusion: "failure" },
      { id: 206, name: "test", status: "in_progress", conclusion: null },
    ]);
    expect(rerunInProgress).toEqual({ ok: null });

    const latestFailed = observeCheckRuns([
      { id: 100, name: "build", status: "completed", conclusion: "success" },
      { id: 101, name: "test", status: "completed", conclusion: "success" },
      { id: 207, name: "test", status: "completed", conclusion: "cancelled" },
    ]);
    expect(latestFailed).toEqual({
      ok: false,
      evidence: {
        refs: [
          { kind: "check-run", id: "100" },
          { kind: "check-run", id: "207" },
        ],
      },
    });

    const byStartedAtFallback = observeCheckRuns([
      { name: "build", status: "completed", conclusion: "success" },
      {
        name: "test",
        status: "completed",
        conclusion: "success",
        started_at: "2026-11-30T10:20:00Z",
      },
      {
        name: "test",
        status: "completed",
        conclusion: "timed_out",
        started_at: "2026-11-30T10:00:00Z",
      },
    ]);
    expect(byStartedAtFallback.ok).toBe(true);
  });

  it("ranks mixed-id check-runs with a strict total order invariant across permutations", () => {
    const build = { id: 1, name: "build", status: "completed", conclusion: "success" };
    const runA = {
      id: 20,
      name: "test",
      status: "completed",
      conclusion: "failure",
      started_at: "2026-11-30T10:00:00Z",
    };
    const runB = {
      id: 10,
      name: "test",
      status: "completed",
      conclusion: "success",
      started_at: "2026-11-30T10:30:00Z",
    };
    const runC = {
      name: "test",
      status: "in_progress",
      conclusion: null,
      started_at: "2026-11-30T10:20:00Z",
    };
    const permutations = [
      [runA, runB, runC],
      [runA, runC, runB],
      [runB, runA, runC],
      [runB, runC, runA],
      [runC, runA, runB],
      [runC, runB, runA],
    ];
    for (const order of permutations) {
      expect(observeCheckRuns([build, ...order])).toEqual({
        ok: true,
        evidence: {
          refs: [
            { kind: "check-run", id: "1" },
            { kind: "check-run", id: "10" },
          ],
        },
      });
    }

    const equalIdEarlier = {
      id: 50,
      name: "test",
      status: "completed",
      conclusion: "failure",
      started_at: "2026-11-30T10:00:00Z",
    };
    const equalIdLater = {
      id: 50,
      name: "test",
      status: "completed",
      conclusion: "success",
      started_at: "2026-11-30T10:30:00Z",
    };
    expect(observeCheckRuns([build, equalIdEarlier, equalIdLater]).ok).toBe(true);
    expect(observeCheckRuns([build, equalIdLater, equalIdEarlier]).ok).toBe(true);
  });

  it("paginates /check-runs across multiple pages to observe reruns and later-page jobs", () => {
    const filler = Array.from({ length: 98 }, (_, idx) => ({
      id: idx + 1,
      name: `other-${String(idx + 1)}`,
      status: "completed",
      conclusion: "success",
    }));
    const seen: WorldNetworkRequest[] = [];
    const observed = githubChecksObserver.observe(
      {
        check: "ci.green",
        args: { head: "abc1234" },
        params: { owner: "acme", name: "api", required: ["build", "test", "deploy"] },
      },
      netWorld(
        [
          {
            path: "/repos/acme/api/commits/abc1234/check-runs?per_page=100&page=1",
            status: 200,
            body: {
              total_count: 102,
              check_runs: [
                { id: 100, name: "build", status: "completed", conclusion: "success" },
                { id: 101, name: "test", status: "completed", conclusion: "failure" },
                ...filler,
              ],
            },
          },
          {
            path: "/repos/acme/api/commits/abc1234/check-runs?per_page=100&page=2",
            status: 200,
            body: {
              total_count: 102,
              check_runs: [
                { id: 500, name: "test", status: "completed", conclusion: "success" },
                { id: 501, name: "deploy", status: "completed", conclusion: "success" },
              ],
            },
          },
          {
            path: "/repos/acme/api/commits/abc1234/status",
            status: 200,
            body: { statuses: [] },
          },
        ],
        seen,
      ),
    );
    expect(seen.map((r) => `${new URL(r.url).pathname}${new URL(r.url).search}`)).toEqual([
      "/repos/acme/api/commits/abc1234/check-runs?per_page=100&page=1",
      "/repos/acme/api/commits/abc1234/check-runs?per_page=100&page=2",
      "/repos/acme/api/commits/abc1234/status?per_page=100&page=1",
    ]);
    expect(observed).toEqual({
      ok: true,
      evidence: {
        refs: [
          { kind: "check-run", id: "100" },
          { kind: "check-run", id: "500" },
          { kind: "check-run", id: "501" },
        ],
      },
    });
  });

  it("refuses to certify green when /check-runs hits the 10-page cap with unread runs remaining", () => {
    const statusStub: Stub = {
      path: "/repos/acme/api/commits/abc1234/status",
      status: 200,
      body: { statuses: [] },
    };
    const pagesWithTotal = Array.from({ length: 10 }, (_, idx) => makeCheckRunsPage(idx + 1, 1050));
    expect(() =>
      githubChecksObserver.observe(
        {
          check: "ci.green",
          args: { head: "abc1234" },
          params: { owner: "acme", name: "api", required: ["build"] },
        },
        netWorld([...pagesWithTotal, statusStub]),
      ),
    ).toThrowError(ObserverError);

    const pagesWithoutTotal = Array.from({ length: 10 }, (_, idx) => makeCheckRunsPage(idx + 1));
    expect(() =>
      githubChecksObserver.observe(
        {
          check: "ci.green",
          args: { head: "abc1234" },
          params: { owner: "acme", name: "api", required: ["build"] },
        },
        netWorld([...pagesWithoutTotal, statusStub]),
      ),
    ).toThrowError(ObserverError);
  });

  it("downgrades stale failed checks at or before after without downgrading green siblings", () => {
    const after = "2026-11-30T10:15:00Z";
    const greenBuild = {
      id: 100,
      name: "build",
      status: "completed",
      conclusion: "success",
      started_at: "2026-11-30T10:00:00Z",
      completed_at: "2026-11-30T10:05:00Z",
    };
    const staleFailedTest = {
      id: 101,
      name: "test",
      status: "completed",
      conclusion: "failure",
      started_at: "2026-11-30T10:00:00Z",
      completed_at: "2026-11-30T10:15:00Z",
    };

    // Stale failed check-run (completed_at <= after) + already-green sibling -> pending
    expect(dispatchCheckRunsWithAfter([greenBuild, staleFailedTest], after)).toEqual({ ok: null });
    // Explicit ±HH:MM timezone offset works identically and preserves byRepo top-level after
    expect(
      dispatchCheckRunsWithAfter([greenBuild, staleFailedTest], "2026-11-30T12:15:00+02:00"),
    ).toEqual({
      ok: null,
    });
    // Empty string means no floor -> returns failure
    expect(dispatchCheckRunsWithAfter([greenBuild, staleFailedTest], "").ok).toBe(false);
    // Fallback to started_at when completed_at is absent
    expect(
      dispatchCheckRunsWithAfter(
        [
          greenBuild,
          {
            id: 102,
            name: "test",
            status: "completed",
            conclusion: "failure",
            started_at: "2026-11-30T10:10:00Z",
          },
        ],
        undefined,
        after,
      ),
    ).toEqual({ ok: null });
    // Missing timestamp on failed check-run is never downgraded
    expect(
      dispatchCheckRunsWithAfter(
        [greenBuild, { id: 103, name: "test", status: "completed", conclusion: "failure" }],
        after,
      ).ok,
    ).toBe(false);

    // Newer pending rerun (started_at > after) -> pending
    expect(
      dispatchCheckRunsWithAfter(
        [
          greenBuild,
          staleFailedTest,
          {
            id: 200,
            name: "test",
            status: "in_progress",
            conclusion: null,
            started_at: "2026-11-30T10:16:00Z",
          },
        ],
        after,
      ),
    ).toEqual({ ok: null });

    // Newer green rerun + older green sibling (never downgraded) -> green
    expect(
      dispatchCheckRunsWithAfter(
        [
          greenBuild,
          staleFailedTest,
          {
            id: 201,
            name: "test",
            status: "completed",
            conclusion: "success",
            started_at: "2026-11-30T10:16:00Z",
            completed_at: "2026-11-30T10:18:00Z",
          },
        ],
        after,
      ),
    ).toEqual({
      ok: true,
      evidence: {
        refs: [
          { kind: "check-run", id: "100" },
          { kind: "check-run", id: "201" },
        ],
        durationMs: 1080000,
      },
    });

    // Newer failed rerun (completed_at > after) -> failed
    expect(
      dispatchCheckRunsWithAfter(
        [
          greenBuild,
          staleFailedTest,
          {
            id: 202,
            name: "test",
            status: "completed",
            conclusion: "failure",
            started_at: "2026-11-30T10:16:00Z",
            completed_at: "2026-11-30T10:17:00Z",
          },
        ],
        after,
      ),
    ).toEqual({
      ok: false,
      evidence: {
        refs: [
          { kind: "check-run", id: "100" },
          { kind: "check-run", id: "202" },
        ],
        durationMs: 1020000,
      },
    });
  });

  it("applies after floor to commit statuses and refuses invalid non-empty after", () => {
    const after = "2026-11-30T10:15:00Z";

    // Stale failed commit status (updated_at <= after) -> pending
    expect(
      observeStatusesWithAfter(
        [{ id: 10, context: "lint", state: "failure", updated_at: "2026-11-30T10:15:00Z" }],
        after,
      ),
    ).toEqual({ ok: null });

    // Stale failed status using created_at fallback -> pending
    expect(
      observeStatusesWithAfter(
        [{ id: 11, context: "lint", state: "error", created_at: "2026-11-30T10:10:00Z" }],
        after,
      ),
    ).toEqual({ ok: null });

    // Older green commit status is never downgraded
    expect(
      observeStatusesWithAfter(
        [{ id: 12, context: "lint", state: "success", updated_at: "2026-11-30T10:00:00Z" }],
        after,
      ),
    ).toEqual({
      ok: true,
      evidence: { refs: [{ kind: "check-run", id: "12" }] },
    });

    // Newer failed commit status (updated_at > after) -> failed
    expect(
      observeStatusesWithAfter(
        [{ id: 13, context: "lint", state: "failure", updated_at: "2026-11-30T10:15:01Z" }],
        after,
      ),
    ).toEqual({
      ok: false,
      evidence: { refs: [{ kind: "check-run", id: "13" }] },
    });

    for (const badAfter of ["2026-11-30T10:15:00", "not-a-date", "2026-02-30T10:15:00Z", 123]) {
      expectObserverErrorCode(
        () => observeStatusesWithAfter([], badAfter),
        "INVALID_OBSERVER_PARAMS",
      );
    }
  });

  it("throws GITHUB_API_ERROR on contradictory empty pagination or non-array check_runs", () => {
    const statusStub: Stub = {
      path: "/repos/acme/api/commits/abc1234/status",
      status: 200,
      body: { statuses: [] },
    };

    const expectGithubApiError = (stubs: readonly Stub[]) => {
      expectObserverErrorCode(
        () =>
          githubChecksObserver.observe(
            {
              check: "ci.green",
              args: { head: "abc1234" },
              params: { owner: "acme", name: "api", required: ["build"] },
            },
            netWorld([...stubs, statusStub]),
          ),
        "GITHUB_API_ERROR",
      );
    };

    // Contradictory empty page 2 while total_count is 101 and only 100 runs fetched
    expectGithubApiError([
      makeCheckRunsPage(1, 101),
      {
        path: "/repos/acme/api/commits/abc1234/check-runs?per_page=100&page=2",
        status: 200,
        body: { total_count: 101, check_runs: [] },
      },
    ]);

    // Non-array check_runs on page 1
    expectGithubApiError([
      {
        path: "/repos/acme/api/commits/abc1234/check-runs?per_page=100&page=1",
        status: 200,
        body: { total_count: 1, check_runs: null },
      },
    ]);

    // Non-array check_runs on page 2 (must not certify green from page 1 prefix)
    expectGithubApiError([
      makeCheckRunsPage(1, 101),
      {
        path: "/repos/acme/api/commits/abc1234/check-runs?per_page=100&page=2",
        status: 200,
        body: { total_count: 101, check_runs: "malformed" },
      },
    ]);
  });

  it("validates requiredPrefixes, allReported, minChecks, exclude, and empty selectors", () => {
    const validCheckRuns = [
      { id: 1, name: "matrix/a", status: "completed", conclusion: "success" },
      { id: 2, name: "matrix/b", status: "completed", conclusion: "success" },
    ];
    const twoGreenWorld = netWorld([
      {
        path: "/repos/acme/api/commits/abc1234/check-runs",
        status: 200,
        body: { check_runs: validCheckRuns },
      },
      {
        path: "/repos/acme/api/commits/abc1234/status",
        status: 200,
        body: { statuses: [] },
      },
    ]);

    expect(
      checkObserver(githubChecksObserver, {
        params: {
          owner: "acme",
          name: "api",
          head: "abc1234",
          allReported: true,
          minChecks: 2,
          exclude: [],
        },
        invalidParams: [
          { params: { owner: "acme", name: "api" }, path: [] },
          { params: { owner: "acme", name: "api", allReported: false }, path: [] },
          {
            params: { byRepo: { api: { owner: "acme", name: "api" } } },
            path: ["byRepo", "api"],
          },
          {
            params: { owner: "acme", name: "api", required: ["build"], minChecks: 1 },
            path: ["minChecks"],
          },
          {
            params: { owner: "acme", name: "api", allReported: false, minChecks: 1 },
            path: ["minChecks"],
          },
          {
            params: { owner: "acme", name: "api", allReported: true, minChecks: 0 },
            path: ["minChecks"],
          },
          {
            params: { owner: "acme", name: "api", allReported: true, minChecks: -2 },
            path: ["minChecks"],
          },
          {
            params: { owner: "acme", name: "api", allReported: true, minChecks: 1.5 },
            path: ["minChecks"],
          },
          {
            params: { owner: "acme", name: "api", allReported: true, minChecks: Number.NaN },
            path: ["minChecks"],
          },
          {
            params: {
              owner: "acme",
              name: "api",
              allReported: true,
              minChecks: Number.MAX_SAFE_INTEGER + 1,
            },
            path: ["minChecks"],
          },
          {
            params: { owner: "acme", name: "api", allReported: true, minChecks: "2" },
            path: ["minChecks"],
          },
          {
            params: { owner: "acme", name: "api", allReported: "true" },
            path: ["allReported"],
          },
          {
            params: { owner: "acme", name: "api", requiredPrefixes: [] },
            path: ["requiredPrefixes"],
          },
          {
            params: { owner: "acme", name: "api", requiredPrefixes: [""] },
            path: ["requiredPrefixes"],
          },
          {
            params: { owner: "acme", name: "api", requiredPrefixes: [1] },
            path: ["requiredPrefixes"],
          },
          {
            params: { owner: "acme", name: "api", requiredPrefixes: "matrix/" },
            path: ["requiredPrefixes"],
          },
          {
            params: { owner: "acme", name: "api", required: [""] },
            path: ["required"],
          },
          {
            params: { owner: "acme", name: "api", allReported: true, exclude: [""] },
            path: ["exclude"],
          },
          {
            params: { owner: "acme", name: "api", allReported: true, exclude: [1] },
            path: ["exclude"],
          },
          {
            params: { owner: "acme", name: "api", allReported: true, exclude: "flaky" },
            path: ["exclude"],
          },
        ],
        cases: [{ check: "ci.green", args: {}, powers: twoGreenWorld, ok: true }],
      }),
    ).toEqual([]);

    expectObserverErrorCode(
      () =>
        githubChecksObserver.observe(
          {
            check: "ci.green",
            args: { head: "abc1234" },
            params: { owner: "acme", name: "api" },
          },
          twoGreenWorld,
        ),
      "INVALID_OBSERVER_PARAMS",
    );
  });

  it("evaluates requiredPrefixes with matrix matches, missing prefixes, failures, and exclude", () => {
    const base = {
      owner: "acme",
      name: "api",
      requiredPrefixes: ["build/", "test/"],
      exclude: ["test/flaky"],
    } as const;

    // All prefixes match >= 1 non-excluded green check; unrelated & excluded runs are omitted from evidence
    expect(
      dispatchChecks(
        base,
        [
          { id: 1, name: "build/linux", status: "completed", conclusion: "success" },
          { id: 2, name: "test/unit", status: "completed", conclusion: "success" },
          { id: 3, name: "test/integration", status: "completed", conclusion: "success" },
          { id: 4, name: "test/flaky", status: "completed", conclusion: "failure" },
          { id: 5, name: "other/noise", status: "completed", conclusion: "failure" },
        ],
        [],
      ),
    ).toEqual({
      ok: true,
      evidence: {
        refs: [
          { kind: "check-run", id: "1" },
          { kind: "check-run", id: "2" },
          { kind: "check-run", id: "3" },
        ],
      },
    });

    // Missing prefix stays pending
    expect(
      dispatchChecks(base, [
        { id: 1, name: "build/linux", status: "completed", conclusion: "success" },
      ]),
    ).toEqual({ ok: null });

    // Only excluded check matches prefix -> counts as missing prefix -> pending
    expect(
      dispatchChecks(base, [
        { id: 1, name: "build/linux", status: "completed", conclusion: "success" },
        { id: 4, name: "test/flaky", status: "completed", conclusion: "success" },
      ]),
    ).toEqual({ ok: null });

    // Pending match under a prefix stays pending
    expect(
      dispatchChecks(base, [
        { id: 1, name: "build/linux", status: "completed", conclusion: "success" },
        { id: 2, name: "test/unit", status: "completed", conclusion: "success" },
        { id: 3, name: "test/integration", status: "in_progress", conclusion: null },
      ]),
    ).toEqual({ ok: null });

    // Failed match under a prefix fails immediately even while another prefix is missing
    expect(
      dispatchChecks(base, [
        { id: 1, name: "build/linux", status: "completed", conclusion: "failure" },
      ]),
    ).toEqual({
      ok: false,
      evidence: { refs: [{ kind: "check-run", id: "1" }] },
    });

    // Commit statuses also satisfy requiredPrefixes
    expect(
      dispatchChecks(
        base,
        [{ id: 1, name: "build/linux", status: "completed", conclusion: "success" }],
        [{ id: 9, context: "test/status", state: "success" }],
      ),
    ).toEqual({
      ok: true,
      evidence: {
        refs: [
          { kind: "check-run", id: "1" },
          { kind: "check-run", id: "9" },
        ],
      },
    });
  });

  it("evaluates allReported with minChecks, exclude, fail-fast, and after floor", () => {
    const params = {
      owner: "acme",
      name: "api",
      allReported: true,
      minChecks: 2,
      exclude: ["flaky"],
    } as const;

    // Zero checks reported -> pending
    expect(dispatchChecks(params, [])).toEqual({ ok: null });

    // Default minChecks is 1 when omitted
    expect(dispatchChecks({ owner: "acme", name: "api", allReported: true }, [])).toEqual({
      ok: null,
    });
    expect(
      dispatchChecks({ owner: "acme", name: "api", allReported: true }, [
        { id: 1, name: "verify", status: "completed", conclusion: "success" },
      ]),
    ).toEqual({
      ok: true,
      evidence: { refs: [{ kind: "check-run", id: "1" }] },
    });

    // Excluded checks do not count toward minChecks and excluded failures do not fail
    expect(
      dispatchChecks(params, [
        { id: 1, name: "build", status: "completed", conclusion: "success" },
        { id: 2, name: "flaky", status: "completed", conclusion: "failure" },
      ]),
    ).toEqual({ ok: null });

    // Reaching minChecks with all non-excluded checks green (check-run + commit status) passes
    expect(
      dispatchChecks(
        params,
        [
          { id: 1, name: "build", status: "completed", conclusion: "success" },
          { id: 2, name: "flaky", status: "completed", conclusion: "failure" },
        ],
        [{ id: 3, context: "lint", state: "success" }],
      ),
    ).toEqual({
      ok: true,
      evidence: {
        refs: [
          { kind: "check-run", id: "1" },
          { kind: "check-run", id: "3" },
        ],
      },
    });

    // Fail fast on a non-excluded failure even below minChecks
    expect(
      dispatchChecks(params, [
        { id: 1, name: "build", status: "completed", conclusion: "failure" },
      ]),
    ).toEqual({
      ok: false,
      evidence: { refs: [{ kind: "check-run", id: "1" }] },
    });

    // Stale failure at or before after is downgraded to pending; newer green rerun passes; newer failure fails
    const withAfter = {
      ...params,
      after: "2026-11-30T10:15:00Z",
    } as const;
    const greenBuild = {
      id: 10,
      name: "build",
      status: "completed",
      conclusion: "success",
      started_at: "2026-11-30T10:00:00Z",
      completed_at: "2026-11-30T10:05:00Z",
    };
    const staleFailedTest = {
      id: 11,
      name: "test",
      status: "completed",
      conclusion: "failure",
      started_at: "2026-11-30T10:00:00Z",
      completed_at: "2026-11-30T10:15:00Z",
    };
    expect(dispatchChecks(withAfter, [greenBuild, staleFailedTest])).toEqual({ ok: null });
    expect(
      dispatchChecks(withAfter, [
        greenBuild,
        staleFailedTest,
        {
          id: 12,
          name: "test",
          status: "completed",
          conclusion: "success",
          started_at: "2026-11-30T10:16:00Z",
          completed_at: "2026-11-30T10:17:00Z",
        },
      ]),
    ).toEqual({
      ok: true,
      evidence: {
        refs: [
          { kind: "check-run", id: "10" },
          { kind: "check-run", id: "12" },
        ],
        durationMs: 1020000,
      },
    });
    expect(
      dispatchChecks(withAfter, [
        greenBuild,
        staleFailedTest,
        {
          id: 13,
          name: "test",
          status: "completed",
          conclusion: "failure",
          started_at: "2026-11-30T10:16:00Z",
          completed_at: "2026-11-30T10:17:00Z",
        },
      ]),
    ).toEqual({
      ok: false,
      evidence: {
        refs: [
          { kind: "check-run", id: "10" },
          { kind: "check-run", id: "13" },
        ],
        durationMs: 1020000,
      },
    });
  });

  it("combines required with allReported and keeps explicit required active even if listed in exclude", () => {
    const combined = {
      owner: "acme",
      name: "api",
      allReported: true,
      minChecks: 1,
      required: ["gate"],
      exclude: ["gate"],
    } as const;

    // minChecks is met by "build", but explicit required "gate" is still missing -> pending
    expect(
      dispatchChecks(combined, [
        { id: 1, name: "build", status: "completed", conclusion: "success" },
      ]),
    ).toEqual({ ok: null });

    // Once explicit required "gate" fails, fails even though "gate" is in exclude
    expect(
      dispatchChecks(combined, [
        { id: 1, name: "build", status: "completed", conclusion: "success" },
        { id: 2, name: "gate", status: "completed", conclusion: "failure" },
      ]),
    ).toEqual({
      ok: false,
      evidence: {
        refs: [
          { kind: "check-run", id: "1" },
          { kind: "check-run", id: "2" },
        ],
      },
    });

    // Both green -> passes
    expect(
      dispatchChecks(combined, [
        { id: 1, name: "build", status: "completed", conclusion: "success" },
        { id: 2, name: "gate", status: "completed", conclusion: "success" },
      ]),
    ).toEqual({
      ok: true,
      evidence: {
        refs: [
          { kind: "check-run", id: "1" },
          { kind: "check-run", id: "2" },
        ],
      },
    });
  });

  it("paginates /status across pages and observes page-2 failures under allReported and requiredPrefixes", () => {
    const emptyCheckRuns: Stub = {
      path: "/repos/acme/api/commits/abc1234/check-runs",
      status: 200,
      body: { check_runs: [] },
    };
    const page1Statuses = Array.from({ length: 30 }, (_, idx) => ({
      id: idx + 1,
      context: `ci/job-${String(idx + 1)}`,
      state: "success",
    }));
    const statusStubs: readonly Stub[] = [
      emptyCheckRuns,
      {
        path: "/repos/acme/api/commits/abc1234/status?per_page=100&page=1",
        status: 200,
        body: { total_count: 31, statuses: page1Statuses },
      },
      {
        path: "/repos/acme/api/commits/abc1234/status?per_page=100&page=2",
        status: 200,
        body: {
          total_count: 31,
          statuses: [{ id: 31, context: "ci/page2-fail", state: "failure" }],
        },
      },
    ];

    for (const params of [
      { owner: "acme", name: "api", allReported: true },
      { owner: "acme", name: "api", requiredPrefixes: ["ci/"] },
    ] satisfies readonly GithubChecksParams[]) {
      const seen: WorldNetworkRequest[] = [];
      const observed = githubChecksObserver.dispatch(
        { check: "ci.green", args: { head: "abc1234" }, params },
        netWorld(statusStubs, seen),
      );
      expect(seen.map((r) => `${new URL(r.url).pathname}${new URL(r.url).search}`)).toEqual([
        "/repos/acme/api/commits/abc1234/check-runs?per_page=100&page=1",
        "/repos/acme/api/commits/abc1234/status?per_page=100&page=1",
        "/repos/acme/api/commits/abc1234/status?per_page=100&page=2",
      ]);
      expect(observed.ok).toBe(false);
      expect(observed.evidence?.refs?.some((ref) => ref.id === "31")).toBe(true);
    }
  });

  it("refuses to certify green on truncated, capped, or malformed /status pages", () => {
    const emptyCheckRuns: Stub = {
      path: "/repos/acme/api/commits/abc1234/check-runs",
      status: 200,
      body: { check_runs: [] },
    };
    const expectStatusApiError = (params: GithubChecksParams, stubs: readonly Stub[]) => {
      expectObserverErrorCode(
        () =>
          githubChecksObserver.dispatch(
            { check: "ci.green", args: { head: "abc1234" }, params },
            netWorld([emptyCheckRuns, ...stubs]),
          ),
        "GITHUB_API_ERROR",
      );
    };

    const selectors: readonly GithubChecksParams[] = [
      { owner: "acme", name: "api", allReported: true },
      { owner: "acme", name: "api", requiredPrefixes: ["ci/"] },
    ];

    for (const params of selectors) {
      // Contradictory empty page 2 while total_count reports 31 statuses
      expectStatusApiError(params, [
        makeStatusesPage(1, 30, 31),
        {
          path: "/repos/acme/api/commits/abc1234/status?per_page=100&page=2",
          status: 200,
          body: { total_count: 31, statuses: [] },
        },
      ]);

      // Exceeds 10-page cap with total_count remaining
      expectStatusApiError(
        params,
        Array.from({ length: 10 }, (_, idx) => makeStatusesPage(idx + 1, 100, 1050)),
      );

      // Exceeds 10-page cap with full pages and no total_count
      expectStatusApiError(
        params,
        Array.from({ length: 10 }, (_, idx) => makeStatusesPage(idx + 1, 100)),
      );

      // Non-array statuses on page 1
      expectStatusApiError(params, [
        {
          path: "/repos/acme/api/commits/abc1234/status?per_page=100&page=1",
          status: 200,
          body: { total_count: 1, statuses: null },
        },
      ]);

      // Non-array statuses on page 2 (must not certify green from page 1)
      expectStatusApiError(params, [
        makeStatusesPage(1, 30, 31),
        {
          path: "/repos/acme/api/commits/abc1234/status?per_page=100&page=2",
          status: 200,
          body: { total_count: 31, statuses: "malformed" },
        },
      ]);
    }
  });

  it("checks open PR merge conflicts only when failOnMergeConflict is true and checks are pending", () => {
    const emptyCheckStubs: readonly Stub[] = [
      {
        path: "/repos/acme/api/commits/abc1234/check-runs",
        status: 200,
        body: { check_runs: [] },
      },
      {
        path: "/repos/acme/api/commits/abc1234/status",
        status: 200,
        body: { statuses: [] },
      },
    ];
    const openPullsStub: Stub = {
      path: "/repos/acme/api/commits/abc1234/pulls",
      status: 200,
      body: [
        {
          number: 41,
          state: "closed",
          head: { sha: "abc1234deadbeef" },
          html_url: "https://github.com/acme/api/pull/41",
        },
        {
          number: 42,
          state: "open",
          head: { sha: "abc1234deadbeef" },
          html_url: "https://github.com/acme/api/pull/42",
        },
        {
          number: 43,
          state: "open",
          head: { sha: "9999999" },
          html_url: "https://github.com/acme/api/pull/43",
        },
      ],
    };

    // Omitted or false failOnMergeConflict makes 0 /pulls calls on 0 check-runs
    for (const params of [
      { owner: "acme", name: "api", required: ["build"] },
      { owner: "acme", name: "api", required: ["build"], failOnMergeConflict: false },
      {
        repo: "api",
        failOnMergeConflict: true,
        byRepo: {
          api: { owner: "acme", name: "api", required: ["build"], failOnMergeConflict: false },
        },
      },
    ] satisfies readonly GithubChecksParams[]) {
      const seen: WorldNetworkRequest[] = [];
      const observed = githubChecksObserver.dispatch(
        { check: "ci.green", args: { head: "abc1234" }, params },
        netWorld(emptyCheckStubs, seen),
      );
      expect(observed).toEqual({ ok: null });
      expect(seen.every((r) => !new URL(r.url).pathname.includes("/pulls"))).toBe(true);
    }

    // Green or failed checks short-circuit with 0 /pulls calls even when failOnMergeConflict is true
    for (const conclusion of ["success", "failure"] as const) {
      const seen: WorldNetworkRequest[] = [];
      const observed = githubChecksObserver.dispatch(
        {
          check: "ci.green",
          args: { head: "abc1234" },
          params: { owner: "acme", name: "api", required: ["build"], failOnMergeConflict: true },
        },
        netWorld(
          [
            {
              path: "/repos/acme/api/commits/abc1234/check-runs",
              status: 200,
              body: {
                check_runs: [{ id: 1, name: "build", status: "completed", conclusion }],
              },
            },
            {
              path: "/repos/acme/api/commits/abc1234/status",
              status: 200,
              body: { statuses: [] },
            },
          ],
          seen,
        ),
      );
      expect(observed.ok).toBe(conclusion === "success");
      expect(seen.every((r) => !new URL(r.url).pathname.includes("/pulls"))).toBe(true);
    }

    // Open PR with mergeable: false fails with pull-request evidence (direct params)
    const dirtyByMergeable = githubChecksObserver.dispatch(
      {
        check: "ci.green",
        args: { head: "abc1234" },
        params: { owner: "acme", name: "api", required: ["build"], failOnMergeConflict: true },
      },
      netWorld([
        ...emptyCheckStubs,
        openPullsStub,
        {
          path: "/repos/acme/api/pulls/42",
          status: 200,
          body: {
            number: 42,
            state: "open",
            head: { sha: "abc1234deadbeef" },
            mergeable: false,
            mergeable_state: "dirty",
            html_url: "https://github.com/acme/api/pull/42",
          },
        },
      ]),
    );
    expect(dirtyByMergeable).toEqual({
      ok: false,
      evidence: {
        refs: [{ kind: "pull-request", id: "42", url: "https://github.com/acme/api/pull/42" }],
      },
    });
    expect(
      checkObserver(githubChecksObserver, {
        params: { owner: "acme", name: "api", required: ["build"], failOnMergeConflict: true },
        cases: [
          {
            check: "ci.green",
            args: { head: "abc1234" },
            powers: netWorld([
              ...emptyCheckStubs,
              openPullsStub,
              {
                path: "/repos/acme/api/pulls/42",
                status: 200,
                body: {
                  number: 42,
                  state: "open",
                  head: { sha: "abc1234deadbeef" },
                  mergeable: false,
                  mergeable_state: "dirty",
                  html_url: "https://github.com/acme/api/pull/42",
                },
              },
            ]),
            ok: false,
          },
        ],
      }),
    ).toEqual([]);

    // Open PR with mergeable_state: "dirty" via top-level byRepo failOnMergeConflict: true fails and falls back to summary url
    const dirtyByState = githubChecksObserver.dispatch(
      {
        check: "ci.green",
        args: { repo: "api", head: "abc1234" },
        params: {
          failOnMergeConflict: true,
          byRepo: { api: { owner: "acme", name: "api", required: ["build"] } },
        },
      },
      netWorld([
        ...emptyCheckStubs,
        openPullsStub,
        {
          path: "/repos/acme/api/pulls/42",
          status: 200,
          body: {
            number: 42,
            state: "open",
            head: { sha: "ABC1234DEADBEEF" },
            mergeable_state: "dirty",
          },
        },
      ]),
    );
    expect(dirtyByState).toEqual({
      ok: false,
      evidence: {
        refs: [{ kind: "pull-request", id: "42", url: "https://github.com/acme/api/pull/42" }],
      },
    });

    // Pending / unknown / clean / closed / stale-head detail states stay pending ({ ok: null })
    for (const detailBody of [
      {
        number: 42,
        state: "open",
        head: { sha: "abc1234deadbeef" },
        mergeable: null,
        mergeable_state: "unknown",
      },
      {
        number: 42,
        state: "open",
        head: { sha: "abc1234deadbeef" },
        mergeable: true,
        mergeable_state: "clean",
      },
      {
        number: 42,
        state: "closed",
        head: { sha: "abc1234deadbeef" },
        mergeable: false,
        mergeable_state: "dirty",
      },
      {
        number: 42,
        state: "open",
        head: { sha: "abc1234cafebabe" },
        mergeable: false,
        mergeable_state: "dirty",
      },
      { number: 42, state: "open", mergeable: false, mergeable_state: "dirty" },
    ]) {
      const observed = githubChecksObserver.dispatch(
        {
          check: "ci.green",
          args: { head: "abc1234" },
          params: { owner: "acme", name: "api", required: ["build"], failOnMergeConflict: true },
        },
        netWorld([
          ...emptyCheckStubs,
          openPullsStub,
          { path: "/repos/acme/api/pulls/42", status: 200, body: detailBody },
        ]),
      );
      expect(observed).toEqual({ ok: null });
    }

    // Full SHA: a PR that advanced to a newer head between /pulls and detail is skipped instead of failing the old commit
    const fullHead = "0123456789abcdef0123456789abcdef01234567";
    const newerHead = "fedcba9876543210fedcba9876543210fedcba98";
    const fullHeadEmptyChecks: readonly Stub[] = [
      {
        path: `/repos/acme/api/commits/${fullHead}/check-runs`,
        status: 200,
        body: { check_runs: [] },
      },
      {
        path: `/repos/acme/api/commits/${fullHead}/status`,
        status: 200,
        body: { statuses: [] },
      },
      {
        path: "/repos/acme/api/actions/runs",
        status: 200,
        body: { total_count: 0, workflow_runs: [] },
      },
    ];
    expect(
      githubChecksObserver.dispatch(
        {
          check: "ci.green",
          args: { head: fullHead },
          params: { owner: "acme", name: "api", required: ["build"], failOnMergeConflict: true },
        },
        netWorld([
          ...fullHeadEmptyChecks,
          {
            path: `/repos/acme/api/commits/${fullHead}/pulls`,
            status: 200,
            body: [
              {
                number: 50,
                state: "open",
                head: { sha: fullHead },
                html_url: "https://github.com/acme/api/pull/50",
              },
            ],
          },
          {
            path: "/repos/acme/api/pulls/50",
            status: 200,
            body: {
              number: 50,
              state: "open",
              head: { sha: newerHead },
              mergeable: false,
              mergeable_state: "dirty",
              html_url: "https://github.com/acme/api/pull/50",
            },
          },
        ]),
      ),
    ).toEqual({ ok: null });

    // Skips an advanced PR and continues inspecting remaining matching open PRs
    expect(
      githubChecksObserver.dispatch(
        {
          check: "ci.green",
          args: { head: fullHead },
          params: { owner: "acme", name: "api", required: ["build"], failOnMergeConflict: true },
        },
        netWorld([
          ...fullHeadEmptyChecks,
          {
            path: `/repos/acme/api/commits/${fullHead}/pulls`,
            status: 200,
            body: [
              {
                number: 50,
                state: "open",
                head: { sha: fullHead },
                html_url: "https://github.com/acme/api/pull/50",
              },
              {
                number: 51,
                state: "open",
                head: { sha: fullHead },
                html_url: "https://github.com/acme/api/pull/51",
              },
            ],
          },
          {
            path: "/repos/acme/api/pulls/50",
            status: 200,
            body: {
              number: 50,
              state: "open",
              head: { sha: newerHead },
              mergeable: false,
              mergeable_state: "dirty",
              html_url: "https://github.com/acme/api/pull/50",
            },
          },
          {
            path: "/repos/acme/api/pulls/51",
            status: 200,
            body: {
              number: 51,
              state: "open",
              head: { sha: fullHead },
              mergeable: false,
              mergeable_state: "dirty",
              html_url: "https://github.com/acme/api/pull/51",
            },
          },
        ]),
      ),
    ).toEqual({
      ok: false,
      evidence: {
        refs: [{ kind: "pull-request", id: "51", url: "https://github.com/acme/api/pull/51" }],
      },
    });

    // 422 on /commits/{head}/pulls returns pending ({ ok: null }); 500 throws GITHUB_API_ERROR
    expect(
      githubChecksObserver.dispatch(
        {
          check: "ci.green",
          args: { head: "abc1234" },
          params: { owner: "acme", name: "api", required: ["build"], failOnMergeConflict: true },
        },
        netWorld([
          ...emptyCheckStubs,
          {
            path: "/repos/acme/api/commits/abc1234/pulls",
            status: 422,
            body: { message: "No commit" },
          },
        ]),
      ),
    ).toEqual({ ok: null });

    expectObserverErrorCode(
      () =>
        githubChecksObserver.dispatch(
          {
            check: "ci.green",
            args: { head: "abc1234" },
            params: { owner: "acme", name: "api", required: ["build"], failOnMergeConflict: true },
          },
          netWorld([
            ...emptyCheckStubs,
            { path: "/repos/acme/api/commits/abc1234/pulls", status: 500, body: "server error" },
          ]),
        ),
      "GITHUB_API_ERROR",
    );
  });

  it("reads checks at the latest merged PR's merge commit only when at is merge-commit", () => {
    const red = "d1dfb07" + "0".repeat(33);
    const green = "dc9410c" + "1".repeat(33);
    const run = (
      params: GithubChecksParams,
      stubs: readonly Stub[],
      args: Readonly<Record<string, unknown>> = { head: "abc1234" },
    ) => {
      const seen: WorldNetworkRequest[] = [];
      const observed = githubChecksObserver.dispatch(
        { check: "ci.green", args, params },
        netWorld(stubs, seen),
      );
      return { observed, paths: seen.map((r) => new URL(r.url).pathname) };
    };
    const direct = { owner: "acme", name: "api", required: ["build"] } as const;
    const headGreen = checkStubsAt("abc1234", "success");

    const omitted = run(direct, headGreen);
    const explicitHead = run({ ...direct, at: "head" }, headGreen);
    expect(omitted.observed.ok).toBe(true);
    expect(explicitHead).toEqual(omitted);
    expect(omitted.paths.some((path) => path.endsWith("/pulls"))).toBe(false);

    const unmerged = run({ ...direct, at: "merge-commit" }, [
      ...headGreen,
      pullsStub([{ number: 7, state: "open", head: { sha: "abc1234deadbeef" } }]),
    ]);
    expect(unmerged.observed).toEqual({ ok: null });
    expect(unmerged.paths).toEqual(["/repos/acme/api/commits/abc1234/pulls"]);

    const redMain = run({ ...direct, at: "merge-commit" }, [
      ...headGreen,
      ...checkStubsAt(red, "failure"),
      pullsStub([mergedPull(68, red, "2026-12-01T10:00:00Z")]),
    ]);
    expect(redMain.observed).toEqual({
      ok: false,
      evidence: {
        refs: [
          { kind: "commit", id: red },
          { kind: "pull-request", id: "68", url: "https://github.com/acme/api/pull/68" },
          { kind: "check-run", id: "2", url: `https://github.com/acme/api/runs/${red}` },
        ],
      },
    });
    expect(redMain.paths).toEqual([
      "/repos/acme/api/commits/abc1234/pulls",
      `/repos/acme/api/commits/${red}/check-runs`,
      `/repos/acme/api/commits/${red}/status`,
    ]);

    const chosenMergeCommit = (list: readonly Record<string, unknown>[]) =>
      run({ ...direct, at: "merge-commit" }, [
        ...checkStubsAt("abc1234", "failure"),
        ...checkStubsAt(red, "failure"),
        ...checkStubsAt(green, "success"),
        pullsStub(list),
      ]).observed.evidence?.refs?.[0];
    const greenCommit = { kind: "commit", id: green };
    expect(
      chosenMergeCommit([
        mergedPull(68, red, "2026-12-01T10:00:00Z"),
        mergedPull(69, green, "2026-12-02T10:00:00Z"),
        mergedPull(70, "d1dfb07", "2026-12-03T10:00:00Z"),
        { number: 71, state: "closed", head: { sha: "abc1234deadbeef" }, merge_commit_sha: red },
      ]),
    ).toEqual(greenCommit);
    expect(
      chosenMergeCommit([
        mergedPull(69, green, "2026-12-02T10:00:00Z"),
        mergedPull(68, red, "2026-12-01T10:00:00Z"),
      ]),
    ).toEqual(greenCommit);
    for (const list of [
      [mergedPull(9, red, "2026-12-02T10:00:00Z"), mergedPull(10, green, "2026-12-02T10:00:00Z")],
      [mergedPull(10, green, "2026-12-02T10:00:00Z"), mergedPull(9, red, "2026-12-02T10:00:00Z")],
    ]) {
      expect(chosenMergeCommit(list)).toEqual(greenCommit);
    }

    const mergedRed = [
      ...headGreen,
      ...checkStubsAt(red, "failure"),
      pullsStub([mergedPull(68, red, "2026-12-01T10:00:00Z")]),
    ];
    const entry = { owner: "acme", name: "api", required: ["build"] } as const;
    for (const [params, args] of [
      [{ repo: "api", at: "merge-commit", byRepo: { api: entry } }, { head: "abc1234" }],
      [
        { repo: "api", at: "head", byRepo: { api: { ...entry, at: "merge-commit" } } },
        { head: "abc1234" },
      ],
      [
        { repo: "api", byRepo: { api: entry } },
        { head: "abc1234", at: "merge-commit" },
      ],
      [entry, { head: "abc1234", at: "merge-commit" }],
    ] satisfies readonly (readonly [GithubChecksParams, Readonly<Record<string, unknown>>])[]) {
      expect(run(params, mergedRed, args).observed.ok).toBe(false);
    }
    expect(
      run({ repo: "api", at: "merge-commit", byRepo: { api: { ...entry, at: "head" } } }, mergedRed)
        .observed.ok,
    ).toBe(true);

    const conflicting = run({ ...direct, at: "merge-commit", failOnMergeConflict: true }, [
      ...checkStubsAt("abc1234", "action_required"),
      pullsStub([{ number: 42, state: "open", head: { sha: "abc1234deadbeef" } }]),
      {
        path: "/repos/acme/api/pulls/42",
        status: 200,
        body: { state: "open", head: { sha: "abc1234deadbeef" }, mergeable: false },
      },
    ]);
    expect(conflicting).toEqual({
      observed: { ok: null },
      paths: ["/repos/acme/api/commits/abc1234/pulls"],
    });

    expect(
      checkObserver(githubChecksObserver, {
        params: { ...direct, head: "abc1234", at: "merge-commit" },
        invalidParams: [
          { params: { ...direct, at: "merge" }, path: ["at"] },
          { params: { byRepo: { api: { ...direct, at: true } } }, path: ["byRepo", "api", "at"] },
          { params: { byRepo: { api: direct }, at: "HEAD" }, path: ["at"] },
        ],
        cases: [{ check: "ci.green", args: {}, powers: netWorld(mergedRed), ok: false }],
      }),
    ).toEqual([]);
    expectObserverErrorCode(
      () => run(direct, headGreen, { head: "abc1234", at: "main" }),
      "INVALID_OBSERVER_PARAMS",
    );
    const nullSeen: WorldNetworkRequest[] = [];
    expectObserverErrorCode(
      () =>
        githubChecksObserver.dispatch(
          { check: "ci.green", args: { head: "abc1234", at: null }, params: direct },
          netWorld(headGreen, nullSeen),
        ),
      "INVALID_OBSERVER_PARAMS",
    );
    expect(nullSeen).toEqual([]);
    for (const configured of ["head", "merge-commit"] as const) {
      for (const at of [null, "wrong"]) {
        const seen: WorldNetworkRequest[] = [];
        expectObserverErrorCode(
          () =>
            githubChecksObserver.dispatch(
              {
                check: "ci.green",
                args: { head: "abc1234", at },
                params: { ...direct, at: configured },
              },
              netWorld(mergedRed, seen),
            ),
          "INVALID_OBSERVER_PARAMS",
        );
        expect(seen).toEqual([]);
      }
    }
  });

  it("with base, reads checks at the merge commit of the pull merged into that branch", () => {
    const run = (params: GithubChecksParams, stubs: readonly Stub[]) => {
      const seen: WorldNetworkRequest[] = [];
      const observed = githubChecksObserver.dispatch(
        { check: "ci.green", args: { repo: "api", head: "abc1234" }, params },
        netWorld(stubs, seen),
      );
      return { observed, paths: seen.map((r) => new URL(r.url).pathname) };
    };
    const entry = { owner: "acme", name: "api", required: ["build"], at: "merge-commit" } as const;
    const twoMerges = [
      ...checkStubsAt(releaseMerge, "success"),
      ...checkStubsAt(mainMerge, "failure"),
      pullsStub(twoPulls),
    ];
    const mainRed = {
      observed: {
        ok: false,
        evidence: {
          refs: [
            { kind: "commit", id: mainMerge },
            { kind: "pull-request", id: "11", url: "https://github.com/acme/api/pull/11" },
            { kind: "check-run", id: "2", url: `https://github.com/acme/api/runs/${mainMerge}` },
          ],
        },
      },
      paths: [
        "/repos/acme/api/commits/abc1234/pulls",
        `/repos/acme/api/commits/${mainMerge}/check-runs`,
        `/repos/acme/api/commits/${mainMerge}/status`,
      ],
    };

    expect(run({ ...entry, base: "main" }, twoMerges)).toEqual(mainRed);
    const unfiltered = run(entry, twoMerges);
    expect(unfiltered.observed.ok).toBe(true);
    expect(unfiltered.observed.evidence?.refs?.[0]).toEqual({ kind: "commit", id: releaseMerge });
    expect(
      run({ ...entry, base: "main" }, [
        ...checkStubsAt(releaseMerge, "success"),
        pullsStub([releasePull]),
      ]),
    ).toEqual({ observed: { ok: null }, paths: ["/repos/acme/api/commits/abc1234/pulls"] });
    expect(
      run(
        {
          byRepo: {
            api: { ...entry, base: "main" },
            web: { ...entry, name: "web", base: "release/1" },
          },
        },
        twoMerges,
      ),
    ).toEqual(mainRed);
    expect(
      checkObserver(githubChecksObserver, {
        params: { ...entry, head: "abc1234", base: "main" },
        invalidParams: [
          { params: { ...entry, base: "" }, path: ["base"] },
          { params: { ...entry, base: 1 }, path: ["base"] },
          { params: { byRepo: { api: { ...entry, base: "" } } }, path: ["byRepo", "api", "base"] },
        ],
        cases: [{ check: "ci.green", args: {}, powers: netWorld(twoMerges), ok: false }],
      }),
    ).toEqual([]);

    const conflictElsewhere = [
      { path: "/repos/acme/api/commits/abc1234/check-runs", status: 200, body: { check_runs: [] } },
      { path: "/repos/acme/api/commits/abc1234/status", status: 200, body: { statuses: [] } },
      pullsStub([
        {
          number: 42,
          state: "open",
          head: { sha: "abc1234deadbeef" },
          base: { ref: "release/1" },
          html_url: "https://github.com/acme/api/pull/42",
        },
      ]),
      {
        path: "/repos/acme/api/pulls/42",
        status: 200,
        body: { state: "open", head: { sha: "abc1234deadbeef" }, mergeable: false },
      },
    ];
    const atHead = { ...entry, at: "head", failOnMergeConflict: true } as const;
    expect(run({ ...atHead, base: "main" }, conflictElsewhere).observed).toEqual({ ok: null });
    expect(run(atHead, conflictElsewhere).observed).toEqual({
      ok: false,
      evidence: {
        refs: [{ kind: "pull-request", id: "42", url: "https://github.com/acme/api/pull/42" }],
      },
    });

    const conflictOnDetailBase = (ref: string) => [
      ...conflictElsewhere.slice(0, 2),
      pullsStub([
        {
          number: 42,
          state: "open",
          head: { sha: "abc1234deadbeef" },
          base: { ref: "main" },
          html_url: "https://github.com/acme/api/pull/42",
        },
      ]),
      {
        path: "/repos/acme/api/pulls/42",
        status: 200,
        body: { state: "open", head: { sha: "abc1234deadbeef" }, base: { ref }, mergeable: false },
      },
    ];
    expect(run({ ...atHead, base: "main" }, conflictOnDetailBase("release/1")).observed).toEqual({
      ok: null,
    });
    expect(run({ ...atHead, base: "main" }, conflictOnDetailBase("main")).observed).toEqual(
      run(atHead, conflictElsewhere).observed,
    );
  });

  it("scans every page of associated pull requests before choosing a merge commit", () => {
    const red = "d1dfb07" + "0".repeat(33);
    const openPulls = Array.from({ length: 100 }, (_, i) => ({
      number: i + 1,
      state: "open",
      head: { sha: "abc1234deadbeef" },
    }));
    const params = { owner: "acme", name: "api", required: ["build"], at: "merge-commit" } as const;
    const dispatch = (stubs: readonly Stub[]) =>
      githubChecksObserver.dispatch(
        { check: "ci.green", args: { head: "abc1234" }, params },
        netWorld([
          ...checkStubsAt("abc1234", "success"),
          ...checkStubsAt(red, "failure"),
          ...stubs,
        ]),
      );

    expect(
      dispatch([
        { path: associatedPullsPath(1), status: 200, body: openPulls },
        {
          path: associatedPullsPath(2),
          status: 200,
          body: [mergedPull(168, red, "2026-12-01T10:00:00Z")],
        },
      ]).ok,
    ).toBe(false);
    expectObserverErrorCode(
      () =>
        dispatch(
          Array.from({ length: 10 }, (_, i) => ({
            path: associatedPullsPath(i + 1),
            status: 200,
            body: openPulls,
          })),
        ),
      "GITHUB_API_ERROR",
    );
  });
});

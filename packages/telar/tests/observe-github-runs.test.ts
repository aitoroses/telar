import { describe, expect, it } from "vitest";
import { checkObserver } from "../src/contract.js";
import {
  ActionError,
  fakeFiles,
  fakeRead,
  type WorldNetworkRequest,
  type WorldPowers,
} from "../src/spec.js";
import {
  githubChecksObserver,
  githubRestartRuns,
  githubUnstartedObserver,
  type GithubChecksParams,
} from "../src/std.js";

const HEAD = "c7da5640c7da5640c7da5640c7da5640c7da5640";
const MERGE = "fedcba9876543210fedcba9876543210fedcba98";
const API = "/repos/acme/api";

interface Stub {
  readonly method?: string;
  readonly path: string;
  readonly status: number;
  readonly body: unknown;
}

function world(stubs: readonly Stub[], seen: WorldNetworkRequest[] = []): WorldPowers {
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
      const method = req.method ?? "GET";
      const full = `${url.pathname}${url.search}`;
      const hit = stubs.find(
        (s) =>
          (s.method ?? "GET") === method &&
          (s.path === full || (!s.path.includes("?") && s.path === url.pathname)),
      );
      if (hit === undefined) throw new Error(`no stub for ${method} ${full}`);
      return {
        status: hit.status,
        headers: { "content-type": "application/json" },
        body: JSON.stringify(hit.body),
        startedAt: "2026-12-07T19:00:00Z",
        endedAt: "2026-12-07T19:00:01Z",
      };
    },
  };
}

interface RunInput {
  readonly id: number;
  readonly conclusion?: string | null;
  readonly status?: string;
  readonly attempt?: number;
  readonly workflow?: number;
  readonly event?: string;
  readonly name?: string;
  readonly sha?: string;
  readonly updatedAt?: string;
  readonly pulls?: readonly number[];
}

function run(r: RunInput): Record<string, unknown> {
  return {
    id: r.id,
    name: r.name ?? "ci",
    path: `.github/workflows/${r.name ?? "ci"}.yml`,
    event: r.event ?? "pull_request",
    workflow_id: r.workflow ?? 7,
    head_sha: r.sha ?? HEAD,
    run_attempt: r.attempt ?? 1,
    status: r.status ?? "completed",
    conclusion: r.conclusion === undefined ? "startup_failure" : r.conclusion,
    html_url: `https://github.com/acme/api/actions/runs/${String(r.id)}`,
    updated_at: r.updatedAt ?? "2026-12-07T19:05:00Z",
    pull_requests: (r.pulls ?? []).map((number) => ({ number, head: { sha: r.sha ?? HEAD } })),
  };
}

const ref = (id: string) => ({
  kind: "workflow-run",
  id,
  url: `https://github.com/acme/api/actions/runs/${id}`,
});

function checksAt(sha: string, checkRuns: readonly unknown[] = []): Stub[] {
  return [
    { path: `${API}/commits/${sha}/check-runs`, status: 200, body: { check_runs: checkRuns } },
    { path: `${API}/commits/${sha}/status`, status: 200, body: { statuses: [] } },
  ];
}

function runsAt(sha: string, runs: readonly unknown[]): Stub {
  return {
    path: `${API}/actions/runs?head_sha=${sha}&per_page=100&page=1`,
    status: 200,
    body: { total_count: runs.length, workflow_runs: runs },
  };
}

const base = { owner: "acme", name: "api", required: ["build"] } as const;

function checks(params: GithubChecksParams, stubs: readonly Stub[], head = HEAD) {
  return githubChecksObserver.dispatch({ check: "ci.green", args: { head }, params }, world(stubs));
}

function unstarted(params: GithubChecksParams, stubs: readonly Stub[], head = HEAD) {
  return githubUnstartedObserver.dispatch(
    { check: "ci.unstarted", args: { head }, params },
    world(stubs),
  );
}

describe("github-checks startupRetries", () => {
  it("fails a pending head on the first startup failure by default, with the run link", () => {
    expect(checks(base, [...checksAt(HEAD), runsAt(HEAD, [run({ id: 501 })])])).toEqual({
      ok: false,
      evidence: { refs: [ref("501")] },
    });
  });

  it("counts action_required as a run that never started", () => {
    const runs = [run({ id: 501, conclusion: "action_required" })];
    expect(checks(base, [...checksAt(HEAD), runsAt(HEAD, runs)]).ok).toBe(false);
    const waiting = [run({ id: 502, conclusion: null, status: "action_required" })];
    expect(checks(base, [...checksAt(HEAD), runsAt(HEAD, waiting)]).ok).toBe(false);
  });

  it("keeps a declared restart pending and fails the next startup failure with both links", () => {
    const p = { ...base, startupRetries: 1 };
    expect(checks(p, [...checksAt(HEAD), runsAt(HEAD, [run({ id: 501 })])])).toEqual({
      ok: null,
    });
    const reopened = [run({ id: 501 }), run({ id: 502 })];
    expect(checks(p, [...checksAt(HEAD), runsAt(HEAD, reopened)])).toEqual({
      ok: false,
      evidence: { refs: [ref("501"), ref("502")] },
    });
  });

  it("keeps a startup failure at or before after pending, as a stale failed check is", () => {
    const stale = [run({ id: 501, updatedAt: "2026-12-07T19:00:01Z" })];
    const after = { ...base, after: "2026-12-07T19:01:00Z" };
    expect(checks(after, [...checksAt(HEAD), runsAt(HEAD, stale)])).toEqual({ ok: null });
    const fresh = [run({ id: 501, updatedAt: "2026-12-07T19:01:01Z" })];
    expect(checks(after, [...checksAt(HEAD), runsAt(HEAD, fresh)])).toEqual({
      ok: false,
      evidence: { refs: [ref("501")] },
    });
    const both = [run({ id: 501, updatedAt: "2026-12-07T19:00:01Z" }), run({ id: 502 })];
    expect(
      checks({ ...after, startupRetries: 1 }, [...checksAt(HEAD), runsAt(HEAD, both)]),
    ).toEqual({ ok: null });
  });

  it("counts the earlier unstarted attempts of a rerun run", () => {
    const p = { ...base, startupRetries: 1 };
    const stubs = [
      ...checksAt(HEAD),
      runsAt(HEAD, [run({ id: 501, attempt: 3 })]),
      { path: `${API}/actions/runs/501/attempts/1`, status: 200, body: run({ id: 501 }) },
      {
        path: `${API}/actions/runs/501/attempts/2`,
        status: 200,
        body: run({ id: 501, conclusion: "failure" }),
      },
    ];
    expect(checks(p, stubs)).toEqual({
      ok: false,
      evidence: {
        refs: [
          {
            kind: "workflow-run",
            id: "501/attempts/1",
            url: "https://github.com/acme/api/actions/runs/501/attempts/1",
          },
          ref("501"),
        ],
      },
    });
  });

  it("judges a workflow by its latest run and groups by workflow and event", () => {
    const restarted = [run({ id: 501 }), run({ id: 502, conclusion: null, status: "queued" })];
    expect(checks(base, [...checksAt(HEAD), runsAt(HEAD, restarted)])).toEqual({ ok: null });
    const otherEvent = [run({ id: 501 }), run({ id: 502, event: "push", conclusion: "success" })];
    expect(checks(base, [...checksAt(HEAD), runsAt(HEAD, otherEvent)]).ok).toBe(false);
  });

  it("drops runs of other heads and of excluded workflows by name or path", () => {
    const other = [run({ id: 501, sha: MERGE })];
    expect(checks(base, [...checksAt(HEAD), runsAt(HEAD, other)])).toEqual({ ok: null });
    const runs = [run({ id: 501, name: "release" })];
    for (const exclude of ["release", ".github/workflows/release.yml"]) {
      expect(
        checks({ ...base, exclude: [exclude] }, [...checksAt(HEAD), runsAt(HEAD, runs)]),
      ).toEqual({ ok: null });
    }
  });

  it("reads no runs for a green or failed verdict or a short sha", () => {
    for (const conclusion of ["success", "failure"]) {
      const seen: WorldNetworkRequest[] = [];
      githubChecksObserver.dispatch(
        { check: "ci.green", args: { head: HEAD }, params: base },
        world(checksAt(HEAD, [{ id: 1, name: "build", status: "completed", conclusion }]), seen),
      );
      expect(seen.map((r) => new URL(r.url).pathname)).toEqual([
        `${API}/commits/${HEAD}/check-runs`,
        `${API}/commits/${HEAD}/status`,
      ]);
    }
    expect(checks(base, checksAt("abc1234"), "abc1234")).toEqual({ ok: null });
  });

  it("pages actions/runs to total_count", () => {
    const first = Array.from({ length: 100 }, (_, i) =>
      run({ id: 1000 + i, workflow: 1000 + i, conclusion: "success" }),
    );
    const stubs = [
      ...checksAt(HEAD),
      {
        path: `${API}/actions/runs?head_sha=${HEAD}&per_page=100&page=1`,
        status: 200,
        body: { total_count: 101, workflow_runs: first },
      },
      {
        path: `${API}/actions/runs?head_sha=${HEAD}&per_page=100&page=2`,
        status: 200,
        body: { total_count: 101, workflow_runs: [run({ id: 501 })] },
      },
    ];
    expect(checks(base, stubs)).toEqual({ ok: false, evidence: { refs: [ref("501")] } });
  });

  it("reads the merge commit's runs in merge-commit mode", () => {
    const stubs = [
      {
        path: `${API}/commits/${HEAD}/pulls`,
        status: 200,
        body: [
          {
            number: 9,
            state: "closed",
            merged_at: "2026-12-07T19:00:00Z",
            merge_commit_sha: MERGE,
            head: { sha: HEAD },
            html_url: "https://github.com/acme/api/pull/9",
          },
        ],
      },
      ...checksAt(MERGE),
      runsAt(MERGE, [run({ id: 501, sha: MERGE, event: "push" })]),
    ];
    expect(checks({ ...base, at: "merge-commit" }, stubs)).toEqual({
      ok: false,
      evidence: {
        refs: [
          { kind: "commit", id: MERGE },
          { kind: "pull-request", id: "9", url: "https://github.com/acme/api/pull/9" },
          ref("501"),
        ],
      },
    });
  });

  it("refuses a startupRetries that is not a non-negative integer", () => {
    expect(
      checkObserver(githubChecksObserver, {
        params: { ...base, head: HEAD },
        invalidParams: [
          { params: { ...base, startupRetries: -1 }, path: ["startupRetries"] },
          { params: { ...base, startupRetries: 1.5 }, path: ["startupRetries"] },
          {
            params: { byRepo: { api: base }, startupRetries: "1" },
            path: ["startupRetries"],
          },
        ],
        cases: [],
      }),
    ).toEqual([]);
  });
});

describe("github-unstarted", () => {
  const p = { ...base, startupRetries: 1 };

  it("owes a restart while the startup failures are within startupRetries", () => {
    expect(unstarted(p, [runsAt(HEAD, [run({ id: 501 })])])).toEqual({
      ok: true,
      evidence: { refs: [ref("501")] },
    });
    expect(unstarted(p, [runsAt(HEAD, [run({ id: 501 }), run({ id: 502 })])])).toEqual({
      ok: null,
    });
    expect(unstarted(base, [runsAt(HEAD, [run({ id: 501 })])])).toEqual({ ok: null });
    const queued = [run({ id: 501 }), run({ id: 502, conclusion: null, status: "queued" })];
    expect(unstarted(p, [runsAt(HEAD, queued)])).toEqual({ ok: null });
    const stale = [run({ id: 501, updatedAt: "2026-12-07T19:00:01Z" })];
    expect(unstarted({ ...p, after: "2026-12-07T19:01:00Z" }, [runsAt(HEAD, stale)])).toEqual({
      ok: null,
    });
  });
});

const pullAt = (number: number) => ({ number, state: "open", head: { sha: HEAD } });
const openPull = (number: number): Stub => ({
  path: `${API}/pulls/${String(number)}`,
  status: 200,
  body: pullAt(number),
});

describe("github-restart-runs", () => {
  const action = githubRestartRuns({ exclude: ["release"] });

  function restart(stubs: readonly Stub[], seen: WorldNetworkRequest[] = []) {
    return action.run({ repo: "acme/api", head: HEAD }, world(stubs, seen));
  }

  it("reruns the run that never started", () => {
    const seen: WorldNetworkRequest[] = [];
    const out = restart(
      [
        runsAt(HEAD, [run({ id: 501, event: "push" })]),
        { method: "POST", path: `${API}/actions/runs/501/rerun`, status: 201, body: {} },
      ],
      seen,
    );
    expect(out).toEqual({ restarted: [{ runId: "501", how: "rerun" }] });
    expect(seen.filter((r) => r.method === "POST").map((r) => new URL(r.url).pathname)).toEqual([
      `${API}/actions/runs/501/rerun`,
    ]);
  });

  it("closes and reopens the pull request once when GitHub refuses pull_request reruns", () => {
    const seen: WorldNetworkRequest[] = [];
    const out = restart(
      [
        runsAt(HEAD, [
          run({ id: 501, pulls: [122] }),
          run({ id: 601, workflow: 8, name: "deploy", pulls: [122] }),
        ]),
        { method: "POST", path: `${API}/actions/runs/501/rerun`, status: 403, body: {} },
        { method: "POST", path: `${API}/actions/runs/601/rerun`, status: 422, body: {} },
        openPull(122),
        { method: "PATCH", path: `${API}/pulls/122`, status: 200, body: {} },
      ],
      seen,
    );
    expect(out).toEqual({
      restarted: [
        { runId: "501", how: "reopen", pull: "122" },
        { runId: "601", how: "reopen", pull: "122" },
      ],
    });
    expect(seen.filter((r) => r.method === "PATCH").map((r) => r.body)).toEqual([
      '{"state":"closed"}',
      '{"state":"open"}',
    ]);
  });

  it("reopens the pull request the refused run names, not another open one on the head", () => {
    const seen: WorldNetworkRequest[] = [];
    const out = restart(
      [
        runsAt(HEAD, [run({ id: 501, pulls: [122] })]),
        { method: "POST", path: `${API}/actions/runs/501/rerun`, status: 403, body: {} },
        { path: `${API}/commits/${HEAD}/pulls`, status: 200, body: [pullAt(123), pullAt(122)] },
        openPull(123),
        openPull(122),
        { method: "PATCH", path: `${API}/pulls/122`, status: 200, body: {} },
        { method: "PATCH", path: `${API}/pulls/123`, status: 200, body: {} },
      ],
      seen,
    );
    expect(out).toEqual({ restarted: [{ runId: "501", how: "reopen", pull: "122" }] });
    expect(seen.filter((r) => r.method === "PATCH").map((r) => new URL(r.url).pathname)).toEqual([
      `${API}/pulls/122`,
      `${API}/pulls/122`,
    ]);
  });

  it("refuses and touches no pull request when the refused run names none, several, or a closed one", () => {
    const closed = {
      path: `${API}/pulls/122`,
      status: 200,
      body: { ...pullAt(122), state: "closed" },
    };
    for (const [pulls, stubs] of [
      [[], []],
      [
        [122, 123],
        [openPull(122), openPull(123)],
      ],
      [[122], [closed]],
    ] as const) {
      const seen: WorldNetworkRequest[] = [];
      expect(() =>
        restart(
          [
            runsAt(HEAD, [run({ id: 501, pulls })]),
            { method: "POST", path: `${API}/actions/runs/501/rerun`, status: 403, body: {} },
            ...stubs,
          ],
          seen,
        ),
      ).toThrow(expect.objectContaining({ code: "PULL_REQUEST_UNRESOLVED" }));
      expect(seen.some((r) => r.method === "PATCH")).toBe(false);
    }
  });

  it("resolves every refused rerun's pull request before closing any", () => {
    const seen: WorldNetworkRequest[] = [];
    expect(() =>
      restart(
        [
          runsAt(HEAD, [
            run({ id: 501, pulls: [122] }),
            run({ id: 601, workflow: 8, name: "deploy" }),
          ]),
          { method: "POST", path: `${API}/actions/runs/501/rerun`, status: 403, body: {} },
          { method: "POST", path: `${API}/actions/runs/601/rerun`, status: 403, body: {} },
          openPull(122),
          { method: "PATCH", path: `${API}/pulls/122`, status: 200, body: {} },
        ],
        seen,
      ),
    ).toThrow(expect.objectContaining({ code: "PULL_REQUEST_UNRESOLVED" }));
    expect(seen.filter((r) => r.method === "POST").length).toBe(2);
    expect(seen.some((r) => r.method === "PATCH")).toBe(false);
  });

  it("restarts only the workflows within their retry budget, as github-unstarted owes them", () => {
    const seen: WorldNetworkRequest[] = [];
    const runs = [
      run({ id: 501, event: "push" }),
      run({ id: 502, event: "push" }),
      run({ id: 601, workflow: 8, name: "deploy", event: "push" }),
    ];
    const out = restart(
      [
        runsAt(HEAD, runs),
        { method: "POST", path: `${API}/actions/runs/502/rerun`, status: 201, body: {} },
        { method: "POST", path: `${API}/actions/runs/601/rerun`, status: 201, body: {} },
      ],
      seen,
    );
    expect(out).toEqual({ restarted: [{ runId: "601", how: "rerun" }] });
    expect(unstarted({ ...base, startupRetries: 1 }, [runsAt(HEAD, runs)])).toEqual({
      ok: true,
      evidence: { refs: [ref("601")] },
    });
    expect(seen.filter((r) => r.method === "POST").length).toBe(1);
  });

  it("restarts nothing for a startup failure at or before after", () => {
    const stale = [run({ id: 501, event: "push", updatedAt: "2026-12-07T19:00:01Z" })];
    expect(
      action.run(
        { repo: "acme/api", head: HEAD, after: "2026-12-07T19:01:00Z" },
        world([runsAt(HEAD, stale)]),
      ),
    ).toEqual({ restarted: [] });
    expect(() =>
      action.run({ repo: "acme/api", head: HEAD, after: "yesterday" }, world([])),
    ).toThrow(ActionError);
  });

  it("restarts nothing once the latest runs started, so a second call is harmless", () => {
    const seen: WorldNetworkRequest[] = [];
    const queued = [
      run({ id: 501, attempt: 2, conclusion: null, status: "queued" }),
      run({ id: 601, workflow: 8, name: "release" }),
    ];
    expect(restart([runsAt(HEAD, queued)], seen)).toEqual({ restarted: [] });
    expect(seen.every((r) => (r.method ?? "GET") === "GET")).toBe(true);
  });

  it("reads the merge commit's runs with at merge-commit and nothing before a merge", () => {
    const merged = {
      path: `${API}/commits/${HEAD}/pulls`,
      status: 200,
      body: [
        {
          number: 9,
          state: "closed",
          merged_at: "2026-12-07T19:00:00Z",
          merge_commit_sha: MERGE,
          head: { sha: HEAD },
        },
      ],
    };
    const out = action.run(
      { repo: "acme/api", head: HEAD, at: "merge-commit" },
      world([
        merged,
        runsAt(MERGE, [run({ id: 701, sha: MERGE, event: "push" })]),
        { method: "POST", path: `${API}/actions/runs/701/rerun`, status: 201, body: {} },
      ]),
    );
    expect(out).toEqual({ restarted: [{ runId: "701", how: "rerun" }] });
    const open = { ...merged, body: [] };
    expect(action.run({ repo: "acme/api", head: HEAD, at: "merge-commit" }, world([open]))).toEqual(
      { restarted: [] },
    );
  });

  it("refuses with GITHUB_API_ERROR when GitHub fails the rerun of a push run", () => {
    expect(() =>
      restart([
        runsAt(HEAD, [run({ id: 501, event: "push" })]),
        { method: "POST", path: `${API}/actions/runs/501/rerun`, status: 403, body: {} },
      ]),
    ).toThrow(ActionError);
  });

  it("refuses invalid params when it is made and a repo that is not owner/name", () => {
    expect(() => githubRestartRuns({ exclude: [""] })).toThrow(ActionError);
    expect(() => githubRestartRuns({ apiAuthority: "" })).toThrow(ActionError);
    expect(() => githubRestartRuns({ startupRetries: -1 })).toThrow(ActionError);
    expect(() => action.run({ repo: "api", head: HEAD }, world([]))).toThrow(
      'repo must be "owner/name"',
    );
  });
});

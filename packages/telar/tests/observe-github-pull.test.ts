import { describe, expect, it } from "vitest";
import { checkObserver } from "../src/contract.js";
import {
  ObserverError,
  fakeFiles,
  fakeRead,
  type WorldNetworkRequest,
  type WorldPowers,
} from "../src/spec.js";
import { GITHUB_PULL_OBSERVER_ID, githubPullObserver, type GithubPullParams } from "../src/std.js";
import { mainMerge, releaseMerge, releasePull, twoPullHead, twoPulls } from "./github-two-pulls.js";

interface Stub {
  readonly path: string;
  readonly status: number;
  readonly body: unknown;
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
      const path = new URL(req.url).pathname;
      const hit = stubs.find((s) => s.path === path);
      if (hit === undefined) throw new Error(`no stub for ${path}`);
      return {
        status: hit.status,
        headers: { "content-type": "application/json" },
        body: typeof hit.body === "string" ? hit.body : JSON.stringify(hit.body),
        startedAt: "2026-12-01T10:00:00Z",
        endedAt: "2026-12-01T10:00:01Z",
      };
    },
  };
}

const observeTwoPulls = (params: GithubPullParams, list: readonly unknown[]) =>
  githubPullObserver.dispatch(
    { check: "github.merged", args: { repo: "api", head: twoPullHead }, params },
    netWorld([{ path: `/repos/acme/api/commits/${twoPullHead}/pulls`, status: 200, body: list }]),
  );

describe("githubPullObserver (telar.std/observe/github-pull/1)", () => {
  it("passes checkObserver across merged, squash-merged, open, empty, closed-unmerged, and multi-PR cases", () => {
    const base = {
      byRepo: { api: { owner: "acme", name: "api" } },
    };

    const mergedPowers = netWorld([
      {
        path: "/repos/acme/api/commits/abc1234/pulls",
        status: 200,
        body: [
          {
            number: 42,
            state: "closed",
            merged_at: "2026-12-01T10:15:52Z",
            merge_commit_sha: "def5678",
            html_url: "https://github.com/acme/api/pull/42",
            head: { sha: "abc1234" },
          },
        ],
      },
    ]);

    const squashPowers = netWorld([
      {
        path: "/repos/acme/api/commits/111aaaa/pulls",
        status: 200,
        body: [
          {
            number: 43,
            state: "closed",
            merged_at: "2026-12-01T10:20:00Z",
            merge_commit_sha: "999ffff",
            html_url: "https://github.com/acme/api/pull/43",
            head: { sha: "111aaaa" },
          },
        ],
      },
    ]);

    const openPowers = netWorld([
      {
        path: "/repos/acme/api/commits/222bbbb/pulls",
        status: 200,
        body: [
          {
            number: 44,
            state: "open",
            merged_at: null,
            merge_commit_sha: "speculative000",
            html_url: "https://github.com/acme/api/pull/44",
            head: { sha: "222bbbb" },
          },
        ],
      },
    ]);

    const emptyPowers = netWorld([
      {
        path: "/repos/acme/api/commits/333cccc/pulls",
        status: 200,
        body: [],
      },
    ]);

    const closedUnmergedPowers = netWorld([
      {
        path: "/repos/acme/api/commits/444dddd/pulls",
        status: 200,
        body: [
          {
            number: 45,
            state: "closed",
            merged_at: null,
            merge_commit_sha: "speculative111",
            html_url: "https://github.com/acme/api/pull/45",
            head: { sha: "444dddd" },
          },
        ],
      },
    ]);

    const multiMergedWinsPowers = netWorld([
      {
        path: "/repos/acme/api/commits/555eeee/pulls",
        status: 200,
        body: [
          {
            number: 46,
            state: "closed",
            merged_at: null,
            merge_commit_sha: null,
            html_url: "https://github.com/acme/api/pull/46",
            head: { sha: "555eeee" },
          },
          {
            number: 47,
            state: "open",
            merged_at: null,
            merge_commit_sha: null,
            html_url: "https://github.com/acme/api/pull/47",
            head: { sha: "555eeee" },
          },
          {
            number: 48,
            state: "closed",
            merged_at: "2026-12-01T10:30:00Z",
            merge_commit_sha: "888eeee",
            html_url: "https://github.com/acme/api/pull/48",
            head: { sha: "555eeee" },
          },
        ],
      },
    ]);

    const multiOpenWinsPowers = netWorld([
      {
        path: "/repos/acme/api/commits/666ffff/pulls",
        status: 200,
        body: [
          {
            number: 49,
            state: "closed",
            merged_at: null,
            merge_commit_sha: null,
            html_url: "https://github.com/acme/api/pull/49",
            head: { sha: "666ffff" },
          },
          {
            number: 50,
            state: "open",
            merged_at: null,
            merge_commit_sha: null,
            html_url: "https://github.com/acme/api/pull/50",
            head: { sha: "666ffff" },
          },
        ],
      },
    ]);

    const otherHeadPowers = netWorld([
      {
        path: "/repos/acme/api/commits/777aaaa/pulls",
        status: 200,
        body: [
          {
            number: 51,
            state: "closed",
            merged_at: "2026-12-01T10:35:00Z",
            merge_commit_sha: "777bbbb",
            html_url: "https://github.com/acme/api/pull/51",
            head: { sha: "0000000" },
          },
        ],
      },
    ]);

    expect(githubPullObserver.id).toBe(GITHUB_PULL_OBSERVER_ID);
    expect(GITHUB_PULL_OBSERVER_ID).toBe("telar.std/observe/github-pull/1");

    expect(
      checkObserver(githubPullObserver, {
        params: base,
        invalidParams: [
          { params: { owner: "", name: "api" }, path: ["owner"] },
          { params: { owner: "acme", name: "bad/name" }, path: ["name"] },
          { params: { owner: "acme", name: "api", apiScheme: "ftp" }, path: ["apiScheme"] },
          {
            params: { byRepo: { api: { owner: "", name: "api" } } },
            path: ["byRepo", "api", "owner"],
          },
        ],
        cases: [
          {
            check: "github.merged",
            args: { repo: "api", head: "abc1234" },
            powers: mergedPowers,
            ok: true,
          },
          {
            check: "github.merged",
            args: { repo: "api", head: "111aaaa" },
            powers: squashPowers,
            ok: true,
          },
          {
            check: "github.merged",
            args: { repo: "api", head: "222bbbb" },
            powers: openPowers,
            ok: null,
          },
          {
            check: "github.merged",
            args: { repo: "api", head: "333cccc" },
            powers: emptyPowers,
            ok: null,
          },
          {
            check: "github.merged",
            args: { repo: "api", head: "444dddd" },
            powers: closedUnmergedPowers,
            ok: false,
          },
          {
            check: "github.merged",
            args: { repo: "api", head: "555eeee" },
            powers: multiMergedWinsPowers,
            ok: true,
          },
          {
            check: "github.merged",
            args: { repo: "api", head: "666ffff" },
            powers: multiOpenWinsPowers,
            ok: null,
          },
          {
            check: "github.merged",
            args: { repo: "api", head: "777aaaa" },
            powers: otherHeadPowers,
            ok: null,
          },
        ],
      }),
    ).toEqual([]);

    expect(
      githubPullObserver.observe(
        { check: "github.merged", args: { repo: "api", head: "abc1234" }, params: base },
        mergedPowers,
      ),
    ).toEqual({
      ok: true,
      evidence: {
        at: "2026-12-01T10:15:52.000Z",
        refs: [
          { kind: "pull-request", id: "42", url: "https://github.com/acme/api/pull/42" },
          { kind: "commit", id: "def5678" },
        ],
      },
    });

    expect(
      githubPullObserver.observe(
        { check: "github.merged", args: { repo: "api", head: "111aaaa" }, params: base },
        squashPowers,
      ),
    ).toEqual({
      ok: true,
      evidence: {
        at: "2026-12-01T10:20:00.000Z",
        refs: [
          { kind: "pull-request", id: "43", url: "https://github.com/acme/api/pull/43" },
          { kind: "commit", id: "999ffff" },
        ],
      },
    });

    const observeHead = (head: string, powers: WorldPowers) =>
      githubPullObserver.observe(
        { check: "github.merged", args: { repo: "api", head }, params: base },
        powers,
      );
    expect(observeHead("222bbbb", openPowers)).toEqual({ ok: null });
    expect(observeHead("333cccc", emptyPowers)).toEqual({
      ok: null,
      unobservable: "no pull request has head 333cccc in acme/api",
    });
    expect(observeHead("777aaaa", otherHeadPowers)).toEqual({
      ok: null,
      unobservable: "no pull request has head 777aaaa in acme/api",
    });

    expect(
      githubPullObserver.observe(
        { check: "github.merged", args: { repo: "api", head: "444dddd" }, params: base },
        closedUnmergedPowers,
      ),
    ).toEqual({
      ok: false,
      evidence: {
        refs: [{ kind: "pull-request", id: "45", url: "https://github.com/acme/api/pull/45" }],
      },
    });

    expect(
      githubPullObserver.observe(
        { check: "github.merged", args: { repo: "api", head: "555eeee" }, params: base },
        multiMergedWinsPowers,
      ),
    ).toEqual({
      ok: true,
      evidence: {
        at: "2026-12-01T10:30:00.000Z",
        refs: [
          { kind: "pull-request", id: "48", url: "https://github.com/acme/api/pull/48" },
          { kind: "commit", id: "888eeee" },
        ],
      },
    });
  });

  it("omits bearerSecret, rejects 422 with GITHUB_UNKNOWN_COMMIT, and throws coded ObserverErrors", () => {
    const seen: WorldNetworkRequest[] = [];
    const okAns = githubPullObserver.observe(
      {
        check: "github.merged",
        args: { head: "deadbeef" },
        params: { owner: "acme", name: "api" },
      },
      netWorld(
        [
          {
            path: "/repos/acme/api/commits/deadbeef/pulls",
            status: 200,
            body: [
              {
                number: 7,
                state: "closed",
                merged_at: "2026-12-01T10:00:00Z",
                merge_commit_sha: "cafebabe",
                html_url: "https://github.com/acme/api/pull/7",
                head: { sha: "deadbeef" },
              },
            ],
          },
        ],
        seen,
      ),
    );
    expect(okAns.ok).toBe(true);
    expect(seen[0]?.bearerSecret).toBeUndefined();
    expect(seen[0]?.url).toBe(
      "https://api.github.com/repos/acme/api/commits/deadbeef/pulls?per_page=100&page=1",
    );

    let unknownErr: unknown;
    try {
      githubPullObserver.observe(
        {
          check: "github.merged",
          args: { head: "0000000" },
          params: { owner: "acme", name: "api" },
        },
        netWorld([
          {
            path: "/repos/acme/api/commits/0000000/pulls",
            status: 422,
            body: { message: "No commit found for SHA: 0000000" },
          },
        ]),
      );
    } catch (err) {
      unknownErr = err;
    }
    expect(unknownErr).toBeInstanceOf(ObserverError);
    if (unknownErr instanceof ObserverError) {
      expect(unknownErr.code).toBe("GITHUB_UNKNOWN_COMMIT");
      expect(unknownErr.message).toBe("head 0000000 is not in acme/api; push it or check the repo");
    }

    let apiErr: unknown;
    try {
      githubPullObserver.observe(
        {
          check: "github.merged",
          args: { head: "deadbeef" },
          params: { owner: "acme", name: "api" },
        },
        netWorld([
          {
            path: "/repos/acme/api/commits/deadbeef/pulls",
            status: 500,
            body: "boom",
          },
        ]),
      );
    } catch (err) {
      apiErr = err;
    }
    expect(apiErr).toBeInstanceOf(ObserverError);
    if (apiErr instanceof ObserverError) {
      expect(apiErr.code).toBe("GITHUB_API_ERROR");
    }

    let badJsonErr: unknown;
    try {
      githubPullObserver.observe(
        {
          check: "github.merged",
          args: { head: "deadbeef" },
          params: { owner: "acme", name: "api" },
        },
        netWorld([
          {
            path: "/repos/acme/api/commits/deadbeef/pulls",
            status: 200,
            body: { not: "an-array" },
          },
        ]),
      );
    } catch (err) {
      badJsonErr = err;
    }
    expect(badJsonErr).toBeInstanceOf(ObserverError);
    if (badJsonErr instanceof ObserverError) {
      expect(badJsonErr.code).toBe("INVALID_OBSERVER_RESPONSE");
    }
  });

  it("matches a merged PR when given a short head SHA", () => {
    const result = githubPullObserver.observe(
      {
        check: "github.merged",
        args: { head: "abc1234" },
        params: { owner: "acme", name: "api" },
      },
      netWorld([
        {
          path: "/repos/acme/api/commits/abc1234/pulls",
          status: 200,
          body: [
            {
              number: 52,
              state: "closed",
              merged_at: "2026-12-01T10:40:00Z",
              merge_commit_sha: "def5678901234567890abcdef1234567890abcde",
              html_url: "https://github.com/acme/api/pull/52",
              head: { sha: "abc1234567890abcdef1234567890abcdef12345" },
            },
          ],
        },
      ]),
    );

    expect(result).toEqual({
      ok: true,
      evidence: {
        at: "2026-12-01T10:40:00.000Z",
        refs: [
          { kind: "pull-request", id: "52", url: "https://github.com/acme/api/pull/52" },
          { kind: "commit", id: "def5678901234567890abcdef1234567890abcde" },
        ],
      },
    });
  });

  it("with base, considers only pulls merged into that branch when one head merged twice", () => {
    const direct = { owner: "acme", name: "api" } as const;
    const mainEvidence = {
      ok: true,
      evidence: {
        at: "2026-12-01T10:00:00.000Z",
        refs: [
          { kind: "pull-request", id: "11", url: "https://github.com/acme/api/pull/11" },
          { kind: "commit", id: mainMerge },
        ],
      },
    };

    expect(observeTwoPulls({ ...direct, base: "main" }, twoPulls)).toEqual(mainEvidence);
    expect(observeTwoPulls({ ...direct, base: "main" }, twoPulls.toReversed())).toEqual(
      mainEvidence,
    );
    expect(observeTwoPulls(direct, twoPulls)).toEqual({
      ok: true,
      evidence: {
        at: "2026-12-02T10:00:00.000Z",
        refs: [
          { kind: "pull-request", id: "10", url: "https://github.com/acme/api/pull/10" },
          { kind: "commit", id: releaseMerge },
        ],
      },
    });
    expect(observeTwoPulls(direct, twoPulls.toReversed())).toEqual(
      observeTwoPulls(direct, twoPulls),
    );
    expect(observeTwoPulls({ ...direct, base: "main" }, [releasePull])).toEqual({
      ok: null,
      unobservable: "no pull request has head abc1234 in acme/api into main",
    });
    expect(
      observeTwoPulls(
        {
          byRepo: {
            api: { ...direct, base: "main" },
            web: { owner: "acme", name: "web", base: "release/1" },
          },
        },
        twoPulls,
      ),
    ).toEqual(mainEvidence);
    expect(
      observeTwoPulls({ byRepo: { api: direct, web: { ...direct, base: "main" } } }, twoPulls),
    ).toEqual(observeTwoPulls(direct, twoPulls));

    expect(
      checkObserver(githubPullObserver, {
        params: { ...direct, base: "main" },
        invalidParams: [
          { params: { ...direct, base: "" }, path: ["base"] },
          { params: { ...direct, base: 1 }, path: ["base"] },
          { params: { byRepo: { api: { ...direct, base: "" } } }, path: ["byRepo", "api", "base"] },
        ],
        cases: [],
      }),
    ).toEqual([]);
  });
});

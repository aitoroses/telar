import { describe, expect, it } from "vitest";
import { fakeFiles, fakeRead, type WorldPowers } from "../src/spec.js";
import { githubPullObserver } from "../src/std.js";

const head = "d4606e8e00000000000000000000000000000000";

function observe(list: readonly unknown[]) {
  const powers: WorldPowers = {
    roots: {},
    files: fakeFiles(),
    read: fakeRead(),
    process: () => {
      throw new Error("unexpected process call");
    },
    network: (req) => {
      const path = new URL(req.url).pathname;
      if (path !== `/repos/acme/telar-guild/commits/${head}/pulls`) throw new Error(`no stub for ${path}`);
      return {
        status: 200,
        headers: { "content-type": "application/json" },
        body: JSON.stringify(list),
        startedAt: "2026-12-07T10:00:00Z",
        endedAt: "2026-12-07T10:00:01Z",
      };
    },
  };
  const params = { byRepo: { "telar-guild": { owner: "acme", name: "telar-guild" } } };
  return githubPullObserver.dispatch(
    { check: "github.merged", args: { repo: "telar-guild", head }, params },
    powers,
  ) as { ok: boolean | null; unobservable?: unknown };
}

const pull = (state: string, merged: boolean) => ({
  number: 7,
  state,
  merged_at: merged ? "2026-12-07T09:00:00Z" : null,
  merge_commit_sha: merged ? "abcdef0" : null,
  html_url: "https://github.com/acme/telar-guild/pull/7",
  head: { sha: head },
});

describe("proof c-000513: github-pull tells no pull request from an open one", () => {
  it("answers unobservable, with why, when no pull request has the head", () => {
    const got = observe([]);
    expect(got.ok).toBeNull();
    expect(typeof got.unobservable).toBe("string");
    expect(got.unobservable).toContain(head);
    expect(got.unobservable).toContain("telar-guild");
  });

  it("answers plain pending for an open pull request", () => {
    const got = observe([pull("open", false)]);
    expect(got.ok).toBeNull();
    expect(got).not.toHaveProperty("unobservable");
  });

  it("keeps merged and closed-unmerged answers as they are", () => {
    expect(observe([pull("closed", true)]).ok).toBe(true);
    expect(observe([pull("closed", true)])).not.toHaveProperty("unobservable");
    expect(observe([pull("closed", false)]).ok).toBe(false);
    expect(observe([pull("closed", false)])).not.toHaveProperty("unobservable");
  });
});

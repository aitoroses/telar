import { existsSync, mkdirSync, realpathSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { PowerError } from "../src/spec.js";
import { gitWorkspace } from "../src/std.js";
import { withScratchDir } from "./telar-bin.js";
import { gitStatus, box, sh, only, entry } from "./git-workspace-fixture.js";

function prepareForRemoval(dir: string, seat: string) {
  const b = box(dir);
  const ws = gitWorkspace(b.powers, b.roots);
  const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
  const prepared = ws.prepare({ seat, branch: `seat/${seat}`, repos });
  return {
    ws,
    bare: join(b.roots.repos, "app.git"),
    workspaces: b.roots.workspaces,
    seatDir: prepared.dir,
    worktree: only(prepared.repos),
  };
}

describe("gitWorkspace", () => {
  it("removes worktrees, assigned branch, config key, and full seat workspace directory; a second remove is a no-op", () => {
    withScratchDir("git-ws-", (dir) => {
      const { ws, bare, seatDir, worktree: wt } = prepareForRemoval(dir, "a");
      const key = `telar-workspace.a:${wt.dir}.branch`;
      expect(sh(bare, "config", "--get", key)).toBe("seat/a");
      writeFileSync(join(wt.dir, "f.txt"), "x");
      sh(wt.dir, "add", "f.txt");
      sh(wt.dir, "commit", "-q", "-m", "seat work");
      mkdirSync(join(seatDir, "app+orphan-20261206T101500Z"), { recursive: true });
      writeFileSync(join(seatDir, "scratch.log"), "temp");
      ws.remove({ seat: "a", repos: ["app", "never-prepared"] });
      expect(existsSync(wt.dir)).toBe(false);
      expect(existsSync(seatDir)).toBe(false);
      expect(entry(bare, wt.dir)).toBeUndefined();
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/a")).toBe(1);
      expect(gitStatus(bare, "config", "--get", key)).toBe(1);
      ws.remove({ seat: "a", repos: ["app"] });
      expect(existsSync(seatDir)).toBe(false);
    });
  });

  it("removes locked and dirty worktrees including leftover +adding staging", () => {
    withScratchDir("git-ws-", (dir) => {
      const { ws, bare, seatDir, worktree: wt } = prepareForRemoval(dir, "s1");
      writeFileSync(join(wt.dir, "dirty.txt"), "uncommitted\n");
      sh(bare, "worktree", "lock", "--reason", "held", wt.dir);
      const staging = join(seatDir, "+adding-app");
      sh(bare, "worktree", "add", "--lock", "--detach", "--", staging, "origin/main");
      writeFileSync(join(staging, "partial.txt"), "dirty-staging\n");

      ws.remove({ seat: "s1", repos: ["app"] });
      expect(entry(bare, wt.dir)).toBeUndefined();
      expect(entry(bare, staging)).toBeUndefined();
      expect(existsSync(seatDir)).toBe(false);
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/s1")).toBe(1);
      expect(gitStatus(bare, "config", "--get", `telar-workspace.s1:${wt.dir}.branch`)).toBe(1);
    });
  });

  it("keeps an unrelated branch after switching away from the assigned branch", () => {
    withScratchDir("git-ws-", (dir) => {
      const { ws, bare, worktree: s1 } = prepareForRemoval(dir, "s1");
      sh(s1.dir, "checkout", "-q", "-b", "unrelated");
      writeFileSync(join(s1.dir, "u.txt"), "keep\n");
      sh(s1.dir, "add", "u.txt");
      sh(s1.dir, "commit", "-q", "-m", "unrelated commit");
      ws.remove({ seat: "s1", repos: ["app"] });
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/s1")).toBe(1);
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/unrelated")).toBe(0);
      expect(gitStatus(bare, "config", "--get", `telar-workspace.s1:${s1.dir}.branch`)).toBe(1);
    });
  });

  it("removes the assigned branch for a detached worktree", () => {
    withScratchDir("git-ws-", (dir) => {
      const { ws, bare, worktree: s2 } = prepareForRemoval(dir, "s2");
      sh(s2.dir, "checkout", "-q", "--detach");
      ws.remove({ seat: "s2", repos: ["app"] });
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/s2")).toBe(1);
    });
  });

  it("keeps an assigned branch checked out in another worktree", () => {
    withScratchDir("git-ws-", (dir) => {
      const { ws, bare, worktree: s3, workspaces } = prepareForRemoval(dir, "s3");
      sh(s3.dir, "checkout", "-q", "--detach");
      const otherWt = join(workspaces, "s4", "app");
      sh(bare, "worktree", "add", "--quiet", "--", otherWt, "seat/s3");
      ws.remove({ seat: "s3", repos: ["app"] });
      expect(existsSync(join(workspaces, "s3"))).toBe(false);
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/s3")).toBe(0);
      expect(gitStatus(bare, "config", "--get", `telar-workspace.s3:${s3.dir}.branch`)).toBe(1);
      sh(bare, "worktree", "remove", "--force", "--", otherWt);
    });
  });

  it("uses the explicit branch when the assignment is missing", () => {
    withScratchDir("git-ws-", (dir) => {
      const { ws, bare, worktree: s5 } = prepareForRemoval(dir, "s5");
      sh(bare, "config", "--unset-all", `telar-workspace.s5:${s5.dir}.branch`);
      ws.remove({ seat: "s5", repos: ["app"], branch: "seat/s5" });
      expect(existsSync(s5.dir)).toBe(false);
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/s5")).toBe(1);
    });
  });

  it("resolves and wipes a nested workspaces root under a granted root and refuses config or ungranted roots", () => {
    withScratchDir("git-ws-", (dir) => {
      const root = realpathSync(dir);
      const stateRoot = join(root, "state");
      const nestedWs = join(stateRoot, "nested", "workspaces");
      const b = box(dir, {
        workspacesPath: nestedWs,
        grantedRoots: { repos: join(root, "repos"), state: stateRoot, config: join(root, "cfg") },
      });
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const prepared = ws.prepare({ seat: "s-nested", branch: "seat/nested", repos });
      expect(prepared.dir).toBe(join(nestedWs, "s-nested"));
      writeFileSync(join(prepared.dir, "extra.txt"), "wipe-me");
      ws.remove({ seat: "s-nested", repos: ["app"] });
      expect(existsSync(prepared.dir)).toBe(false);
      expect(existsSync(nestedWs)).toBe(true);
      const bare = join(b.roots.repos, "app.git");
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/nested")).toBe(1);
      expect(
        gitStatus(
          bare,
          "config",
          "--get",
          `telar-workspace.s-nested:${join(nestedWs, "s-nested", "app")}.branch`,
        ),
      ).toBe(1);

      const badConfig = gitWorkspace(b.powers, {
        repos: b.roots.repos,
        workspaces: join(root, "cfg", "ws"),
      });
      b.calls.length = 0;
      expect(() => badConfig.prepare({ seat: "s1", branch: "seat/s1", repos })).toThrowError(
        PowerError,
      );
      expect(b.calls).toHaveLength(0);

      const ungranted = gitWorkspace(b.powers, {
        repos: b.roots.repos,
        workspaces: join(root, "outside"),
      });
      expect(() => ungranted.remove({ seat: "s1", repos: ["app"] })).toThrowError(PowerError);
      expect(b.calls).toHaveLength(0);
    });
  });
});

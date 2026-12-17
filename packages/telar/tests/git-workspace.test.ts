import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { PowerError } from "../src/spec.js";
import { GIT_WORKSPACE_LOCK_REF, gitWorkspace } from "../src/std.js";
import { withScratchDir } from "./telar-bin.js";
import {
  gitStatus,
  box,
  sh,
  codeOf,
  only,
  allowed,
  head,
  plantLock,
  FIXED_NOW_ISO,
  FIXED_STALE_ISO,
} from "./git-workspace-fixture.js";

describe("gitWorkspace", () => {
  it("gives a seat one worktree per repo, on its branch, at origin/<base>", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [
        { id: "app", url: b.origin("app"), base: "main" },
        { id: "lib", url: b.origin("lib"), base: "main" },
      ];
      const out = ws.prepare({ seat: "s-000001", branch: "seat/s-000001", repos });
      expect(out.dir).toBe(join(b.roots.workspaces, "s-000001"));
      expect(out.repos.map((r) => r.id)).toEqual(["app", "lib"]);
      for (const r of out.repos) {
        expect(sh(r.dir, "branch", "--show-current")).toBe("seat/s-000001");
        expect(head(r.dir)).toBe(head(b.origin(r.id)));
      }
      expect(sh(join(b.roots.repos, "app.git"), "rev-parse", "--is-bare-repository")).toBe("true");
      expect(
        sh(join(b.roots.repos, "app.git"), "for-each-ref", "--format=%(refname)", "refs/heads"),
      ).toBe("refs/heads/seat/s-000001");
    });
  });

  it("keeps a seat's uncommitted work on re-prepare and fetches new upstream commits", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const first = only(ws.prepare({ seat: "s1", branch: "s1", repos }).repos);
      writeFileSync(join(first.dir, "draft.md"), "wip");
      sh(b.origin("app"), "commit", "-q", "--allow-empty", "-m", "second");
      ws.prepare({ seat: "s1", branch: "s1", repos });
      expect(existsSync(join(first.dir, "draft.md"))).toBe(true);
      expect(head(join(b.roots.repos, "app.git"), "refs/remotes/origin/main")).toBe(
        head(b.origin("app")),
      );
    });
  });

  it("gives another seat its own worktree and branch over the same bare repo", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const a = only(ws.prepare({ seat: "a", branch: "work/a", repos }).repos);
      const c = only(ws.prepare({ seat: "b", branch: "work/b", repos }).repos);
      expect(a.dir).not.toBe(c.dir);
      expect(sh(c.dir, "branch", "--show-current")).toBe("work/b");
      expect(
        sh(join(b.roots.repos, "app.git"), "worktree", "list", "--porcelain").match(/^worktree /gm),
      ).toHaveLength(3);
    });
  });

  it("refuses with WORKSPACE_BUSY while another seat's fresh lock is held, and breaks a stale one", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      ws.prepare({ seat: "a", branch: "a", repos });
      const bare = join(b.roots.repos, "app.git");
      sh(b.origin("app"), "commit", "-q", "--allow-empty", "-m", "second");

      plantLock(bare, "other", FIXED_NOW_ISO);
      expect(codeOf(() => ws.prepare({ seat: "a", branch: "a", repos }))).toBe("WORKSPACE_BUSY");
      expect(head(bare, "refs/remotes/origin/main")).not.toBe(head(b.origin("app")));
      sh(bare, "update-ref", "-d", GIT_WORKSPACE_LOCK_REF);

      plantLock(bare, "crashed", FIXED_STALE_ISO);
      ws.prepare({ seat: "a", branch: "a", repos });
      expect(head(bare, "refs/remotes/origin/main")).toBe(head(b.origin("app")));
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", GIT_WORKSPACE_LOCK_REF)).toBe(1);
    });
  });

  it("throws GIT_COMMAND_FAILED on a failing fetch and leaves no lock", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: join(dir, "missing"), base: "main" }];
      expect(codeOf(() => ws.prepare({ seat: "a", branch: "a", repos }))).toBe(
        "GIT_COMMAND_FAILED",
      );
      const bare = join(b.roots.repos, "app.git");
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", GIT_WORKSPACE_LOCK_REF)).toBe(1);
    });
  });

  it("refuses a symlinked workspace prefix in prepare and remove before any git or mv call", () => {
    withScratchDir("git-ws-", (dir) => {
      const root = realpathSync(dir);
      const outside = join(root, "outside");
      mkdirSync(outside, { recursive: true });
      writeFileSync(join(outside, "keep.txt"), "do-not-touch\n");
      const stateRoot = join(root, "state");
      mkdirSync(stateRoot, { recursive: true });
      symlinkSync(outside, join(stateRoot, "linked"));
      const b = box(dir, {
        workspacesPath: join(stateRoot, "linked", "ws"),
        grantedRoots: { repos: join(root, "repos"), state: stateRoot },
        skipMkdirWorkspaces: true,
      });
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      b.calls.length = 0;

      expect(() => ws.prepare({ seat: "s-sym", branch: "seat/s-sym", repos })).toThrowError(
        PowerError,
      );
      expect(b.calls).toHaveLength(0);

      expect(() => ws.remove({ seat: "s-sym", repos: ["app"] })).toThrowError(PowerError);
      expect(b.calls).toHaveLength(0);

      expect(readFileSync(join(outside, "keep.txt"), "utf8")).toBe("do-not-touch\n");
      expect(readdirSync(outside)).toEqual(["keep.txt"]);
    });
  });

  it("refuses a bad seat, id, url, branch or base before running git", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const url = b.origin("app");
      const prepare = (seat: string, id: string, u: string, branch: string, base: string) => () =>
        ws.prepare({ seat, branch, repos: [{ id, url: u, base }] });
      expect(codeOf(prepare("../x", "app", url, "a", "main"))).toBe("INVALID_SEGMENT");
      expect(codeOf(prepare("a", "a/b", url, "a", "main"))).toBe("INVALID_SEGMENT");
      expect(codeOf(prepare("a", "..", url, "a", "main"))).toBe("INVALID_SEGMENT");
      expect(codeOf(prepare("-a", "app", url, "a", "main"))).toBe("INVALID_SEGMENT");
      expect(codeOf(() => ws.remove({ seat: "a", repos: ["../x"] }))).toBe("INVALID_SEGMENT");
      expect(codeOf(prepare("a", "+adding-app", url, "a", "main"))).toBe("INVALID_SEGMENT");
      expect(codeOf(prepare("a", "app+orphan-20261206T101500Z", url, "a", "main"))).toBe(
        "INVALID_SEGMENT",
      );
      expect(b.calls).toHaveLength(0);
      expect(codeOf(prepare("a", "app", "--upload-pack=touch /tmp/x", "a", "main"))).toBe(
        "INVALID_REF",
      );
      expect(codeOf(prepare("a", "app", url, "-f", "main"))).toBe("INVALID_REF");
      expect(codeOf(prepare("a", "app", url, "a", "--orphan"))).toBe("INVALID_REF");
      expect(b.calls).toHaveLength(0);
      expect(codeOf(prepare("a", "app", url, "a..b", "main"))).toBe("INVALID_REF");
      expect(codeOf(prepare("a", "app", url, "a", "@{-1}"))).toBe("INVALID_REF");
      expect(b.calls.every((c) => c.args?.[0] === "check-ref-format")).toBe(true);
    });
  });

  it("makes only the calls GIT_WORKSPACE_GRANT allows", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      mkdirSync(join(b.roots.workspaces, "a", "app"), { recursive: true });
      ws.prepare({ seat: "a", branch: "a", repos });
      plantLock(join(b.roots.repos, "app.git"), "crashed", "2000-01-01T00:00:00.000Z");
      ws.prepare({ seat: "a", branch: "a", repos });
      ws.remove({ seat: "a", repos: ["app"] });
      expect(b.calls.length).toBeGreaterThan(0);
      expect(b.calls.some((c) => c.executable === "rmdir")).toBe(false);
      expect(
        b.calls.some(
          (c) => c.executable === "git" && c.args?.[0] === "branch" && c.args[1] === "-D",
        ),
      ).toBe(true);
      expect(b.calls.some((c) => c.executable === "mv")).toBe(true);
      expect(b.calls.filter((c) => !allowed(c))).toEqual([]);
    });
  });
});

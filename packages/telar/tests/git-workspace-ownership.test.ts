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
import { type WorldPowers } from "../src/spec.js";
import { gitWorkspace } from "../src/std.js";
import { withScratchDir } from "./telar-bin.js";
import { gitStatus, box, sh, codeOf, only, entry } from "./git-workspace-fixture.js";

describe("gitWorkspace", () => {
  it("matches worktrees by exact resolved path and ignores matching suffixes in other workspace roots", () => {
    withScratchDir("git-ws-", (dir) => {
      const root = realpathSync(dir);
      const otherWs = join(root, "other", "workspaces");
      const currentWs = join(root, "current", "workspaces");
      const b = box(dir, {
        workspacesPath: otherWs,
        grantedRoots: {
          repos: join(root, "repos"),
          other: join(root, "other"),
          current: join(root, "current"),
        },
      });
      mkdirSync(currentWs, { recursive: true });
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const bare = join(b.roots.repos, "app.git");

      const wsOther = gitWorkspace(b.powers, { repos: b.roots.repos, workspaces: otherWs });
      const otherWt = only(wsOther.prepare({ seat: "s-dup", branch: "seat/other", repos }).repos);
      writeFileSync(join(otherWt.dir, "keep.txt"), "other-seat\n");
      sh(bare, "worktree", "lock", "--reason", "other-root", otherWt.dir);

      const wsCurrent = gitWorkspace(b.powers, {
        repos: b.roots.repos,
        workspaces: `${join(root, "current")}/./workspaces//`,
      });
      const currentPrepared = wsCurrent.prepare({ seat: "s-dup", branch: "seat/current", repos });
      const currentWt = only(currentPrepared.repos);
      expect(currentWt.dir).toBe(join(currentWs, "s-dup", "app"));
      expect(existsSync(otherWt.dir)).toBe(true);
      expect(entry(bare, otherWt.dir)).toContain("locked");

      wsCurrent.remove({ seat: "s-dup", repos: ["app"] });
      expect(existsSync(join(currentWs, "s-dup"))).toBe(false);
      expect(existsSync(otherWt.dir)).toBe(true);
      expect(readFileSync(join(otherWt.dir, "keep.txt"), "utf8")).toBe("other-seat\n");
      expect(entry(bare, otherWt.dir)).toContain("locked");
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/other")).toBe(0);
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/current")).toBe(
        1,
      );
    });
  });

  it("refuses a conflicting explicit branch in remove before mutating any repo or workspace", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [
        { id: "first", url: b.origin("first"), base: "main" },
        { id: "second", url: b.origin("second"), base: "main" },
      ];
      ws.prepare({ seat: "s-owned", branch: "seat/owned", repos });
      const bareFirst = join(b.roots.repos, "first.git");
      const bareSecond = join(b.roots.repos, "second.git");
      sh(bareFirst, "branch", "seat/unrelated", "origin/main");
      sh(bareSecond, "branch", "seat/unrelated", "origin/main");

      expect(
        codeOf(() =>
          ws.remove({ seat: "s-owned", repos: ["first", "second"], branch: "seat/unrelated" }),
        ),
      ).toBe("INVALID_REF");

      for (const [id, bare] of [
        ["first", bareFirst],
        ["second", bareSecond],
      ] as const) {
        const wtPath = join(b.roots.workspaces, "s-owned", id);
        expect(existsSync(wtPath)).toBe(true);
        expect(entry(bare, wtPath)).toContain("branch refs/heads/seat/owned");
        expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/owned")).toBe(
          0,
        );
        expect(
          gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/unrelated"),
        ).toBe(0);
        expect(sh(bare, "config", "--get", `telar-workspace.s-owned:${wtPath}.branch`)).toBe(
          "seat/owned",
        );
      }

      ws.remove({ seat: "s-owned", repos: ["first", "second"], branch: "seat/owned" });
      expect(existsSync(join(b.roots.workspaces, "s-owned"))).toBe(false);
      for (const bare of [bareFirst, bareSecond]) {
        expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/owned")).toBe(
          1,
        );
        expect(
          gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/unrelated"),
        ).toBe(0);
      }
    });
  });

  it("keys branch ownership by exact workspace path so two roots sharing a bare repo both tear down cleanly", () => {
    withScratchDir("git-ws-", (dir) => {
      const root = realpathSync(dir);
      const firstWs = join(root, "first", "workspaces");
      const secondWs = join(root, "second", "workspaces");
      const b = box(dir, {
        workspacesPath: firstWs,
        grantedRoots: {
          repos: join(root, "repos"),
          first: join(root, "first"),
          second: join(root, "second"),
        },
      });
      mkdirSync(secondWs, { recursive: true });
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const bare = join(b.roots.repos, "app.git");

      const wsFirst = gitWorkspace(b.powers, { repos: b.roots.repos, workspaces: firstWs });
      const wsSecond = gitWorkspace(b.powers, { repos: b.roots.repos, workspaces: secondWs });
      const wtFirst = only(wsFirst.prepare({ seat: "s-dup", branch: "seat/first", repos }).repos);
      const wtSecond = only(
        wsSecond.prepare({ seat: "s-dup", branch: "seat/second", repos }).repos,
      );
      const keyFirst = `telar-workspace.s-dup:${wtFirst.dir}.branch`;
      const keySecond = `telar-workspace.s-dup:${wtSecond.dir}.branch`;
      expect(sh(bare, "config", "--get", keyFirst)).toBe("seat/first");
      expect(sh(bare, "config", "--get", keySecond)).toBe("seat/second");

      wsFirst.remove({ seat: "s-dup", repos: ["app"], branch: "seat/first" });
      expect(existsSync(join(firstWs, "s-dup"))).toBe(false);
      expect(existsSync(wtSecond.dir)).toBe(true);
      expect(gitStatus(bare, "config", "--get", keyFirst)).toBe(1);
      expect(sh(bare, "config", "--get", keySecond)).toBe("seat/second");
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/first")).toBe(1);
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/second")).toBe(0);

      wsSecond.remove({ seat: "s-dup", repos: ["app"], branch: "seat/second" });
      expect(existsSync(join(secondWs, "s-dup"))).toBe(false);
      expect(gitStatus(bare, "config", "--get", keySecond)).toBe(1);
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/second")).toBe(1);
    });
  });

  it("matches worktrees through symlinked alias directories by resolving paths on both sides", () => {
    withScratchDir("git-ws-", (dir) => {
      const root = realpathSync(dir);
      const realBase = join(root, "private-root");
      const aliasBase = join(root, "alias-root");
      const realWs = join(realBase, "workspaces");
      const aliasWs = join(aliasBase, "workspaces");
      mkdirSync(realWs, { recursive: true });
      symlinkSync(realBase, aliasBase);
      const b = box(dir, {
        workspacesPath: realWs,
        grantedRoots: {
          repos: join(root, "repos"),
          workspaces: realWs,
        },
      });
      const remap = (cwd: string): string =>
        cwd === aliasWs
          ? realWs
          : cwd.startsWith(`${aliasWs}/`)
            ? `${realWs}${cwd.slice(aliasWs.length)}`
            : cwd;
      const aliasPowers: WorldPowers = {
        ...b.powers,
        roots: { ...b.powers.roots, workspaces: aliasWs },
        process: (req) =>
          b.powers.process({
            ...req,
            ...(req.cwd !== undefined ? { cwd: remap(req.cwd) } : {}),
          }),
      };
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const bare = join(b.roots.repos, "app.git");
      const ws = gitWorkspace(aliasPowers, { repos: b.roots.repos, workspaces: aliasWs });

      ws.prepare({ seat: "s-alias", branch: "seat/alias", repos });
      const realWt = join(realWs, "s-alias", "app");
      writeFileSync(join(realWt, "keep.txt"), "still-here\n");
      sh(bare, "worktree", "lock", "--reason", "alias-lock", realWt);

      const second = ws.prepare({ seat: "s-alias", branch: "seat/alias", repos });
      expect(second.notes).toEqual([`unlocked ${realWt}; it was left locked by an earlier add`]);
      expect(readFileSync(join(realWt, "keep.txt"), "utf8")).toBe("still-here\n");
      expect(readdirSync(join(realWs, "s-alias"))).toEqual(["app"]);

      ws.remove({ seat: "s-alias", repos: ["app"] });
      expect(existsSync(join(realWs, "s-alias"))).toBe(false);
      expect(sh(bare, "worktree", "list", "--porcelain").match(/^worktree /gm)?.length).toBe(1);
      expect(gitStatus(bare, "rev-parse", "--verify", "--quiet", "refs/heads/seat/alias")).toBe(1);
    });
  });
});

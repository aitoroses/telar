import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { type WorldPowers } from "../src/spec.js";
import { gitWorkspace } from "../src/std.js";
import { withScratchDir } from "./telar-bin.js";
import { box, sh, codeOf, only, entry } from "./git-workspace-fixture.js";

describe("gitWorkspace", () => {
  it("clears what a killed add left at +adding-<id> and only ever adds there", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      ws.prepare({ seat: "warm", branch: "warm", repos });
      const bare = join(b.roots.repos, "app.git");
      const staging = join(b.roots.workspaces, "a", "+adding-app");
      const final = join(b.roots.workspaces, "a", "app");
      sh(
        bare,
        "worktree",
        "add",
        "--lock",
        "--reason",
        "initializing",
        "-b",
        "a",
        "--",
        staging,
        "origin/main",
      );
      b.calls.length = 0;
      const out = ws.prepare({ seat: "a", branch: "a", repos });
      expect(entry(bare, final)).toContain("branch refs/heads/a");
      expect(entry(bare, final)).not.toContain("locked");
      expect(entry(bare, staging)).toBeUndefined();
      expect(existsSync(staging)).toBe(false);
      expect(out.notes).toEqual([]);
      const adds = b.calls.filter((c) => c.args?.[0] === "worktree" && c.args[1] === "add");
      expect(adds.map((c) => c.args?.includes(staging))).toEqual([true]);
    });
  });

  it("moves a directory with no worktree entry at the final path aside, with its files intact", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const seatDir = join(b.roots.workspaces, "a");
      mkdirSync(join(seatDir, "app"), { recursive: true });
      writeFileSync(join(seatDir, "app", "keep.txt"), "orphan\n");
      const out = ws.prepare({ seat: "a", branch: "a", repos });
      const aside = readdirSync(seatDir).filter((n) => n.startsWith("app+orphan-"));
      expect(aside).toEqual([expect.stringMatching(/^app\+orphan-\d{8}T\d{6}Z$/)]);
      expect(readFileSync(join(seatDir, only(aside), "keep.txt"), "utf8")).toBe("orphan\n");
      expect(sh(join(seatDir, "app"), "branch", "--show-current")).toBe("a");
      expect(out.notes).toEqual([
        `moved ${join(seatDir, "app")} aside to ${join(seatDir, only(aside))}; it was not a worktree`,
      ]);
    });
  });

  it("moves a second orphan to a fresh name when the first one's name is taken", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const powers: WorldPowers = {
        ...b.powers,
        process: (req) => ({ ...b.powers.process(req), startedAt: "2026-12-06T10:15:00.000Z" }),
      };
      const ws = gitWorkspace(powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const seatDir = join(b.roots.workspaces, "a");
      const final = join(seatDir, "app");
      mkdirSync(final, { recursive: true });
      writeFileSync(join(final, "first.txt"), "1\n");
      ws.prepare({ seat: "a", branch: "a", repos });
      sh(join(b.roots.repos, "app.git"), "worktree", "remove", "--force", "--", final);
      mkdirSync(final);
      writeFileSync(join(final, "second.txt"), "2\n");
      const out = ws.prepare({ seat: "a", branch: "a", repos });
      const first = join(seatDir, "app+orphan-20261206T101500Z");
      const second = `${first}-1`;
      expect(readdirSync(first)).toEqual(["first.txt"]);
      expect(readFileSync(join(second, "second.txt"), "utf8")).toBe("2\n");
      expect(out.notes).toEqual([`moved ${final} aside to ${second}; it was not a worktree`]);
    });
  });

  it("leaves a prepared repo whose id differs from app's staging name only in case", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const url = b.origin("app");
      const other = only(
        ws.prepare({ seat: "a", branch: "a", repos: [{ id: ".ADDING-app", url, base: "main" }] })
          .repos,
      );
      writeFileSync(join(other.dir, "wip.txt"), "wip\n");
      const out = ws.prepare({ seat: "a", branch: "b", repos: [{ id: "app", url, base: "main" }] });
      expect(readFileSync(join(other.dir, "wip.txt"), "utf8")).toBe("wip\n");
      expect(sh(other.dir, "branch", "--show-current")).toBe("a");
      expect(out.notes).toEqual([]);
    });
  });

  it("touches no directory whose name is a valid repo id, in any spelling of the staging or orphan names", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const powers: WorldPowers = {
        ...b.powers,
        process: (req) => ({ ...b.powers.process(req), startedAt: "2026-12-06T10:15:00.000Z" }),
      };
      const ws = gitWorkspace(powers, b.roots);
      const seatDir = join(b.roots.workspaces, "a");
      const spellings = [
        ".adding-app",
        ".ADDING-app",
        ".Adding-App",
        "app.orphan-20261206T101500Z",
        "app.ORPHAN-20261206T101500Z",
        "app.orphan-20261206T101500Z-1",
        ".adding-app.orphan-20261206T101500Z",
        "adding-app",
        "app-orphan-20261206T101500Z",
        "app_orphan-20261206T101500Z",
      ];
      spellings.forEach((name, i) => {
        mkdirSync(join(seatDir, name), { recursive: true });
        writeFileSync(join(seatDir, name, `f${String(i)}.txt`), name);
      });
      mkdirSync(join(seatDir, "app"));
      const out = ws.prepare({
        seat: "a",
        branch: "a",
        repos: [{ id: "app", url: b.origin("app"), base: "main" }],
      });
      spellings.forEach((name, i) => {
        expect(readFileSync(join(seatDir, name, `f${String(i)}.txt`), "utf8")).toBe(name);
      });
      expect(out.notes).toEqual([
        `moved ${join(seatDir, "app")} aside to ${join(seatDir, "app+orphan-20261206T101500Z")}; it was not a worktree`,
      ]);
    });
  });

  it("unlocks a locked final entry whose directory is gone and prepares it in the same call", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const wt = only(ws.prepare({ seat: "a", branch: "a", repos }).repos);
      const bare = join(b.roots.repos, "app.git");
      sh(bare, "worktree", "lock", "--reason", "initializing", wt.dir);
      rmSync(wt.dir, { recursive: true });
      const out = ws.prepare({ seat: "a", branch: "a", repos });
      expect(sh(wt.dir, "branch", "--show-current")).toBe("a");
      expect(entry(bare, wt.dir)).not.toContain("locked");
      expect(out.notes).toEqual([`unlocked ${wt.dir}; it was left locked by an earlier add`]);
    });
  });

  it("unlocks a locked final worktree and keeps its untracked files", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const wt = only(ws.prepare({ seat: "a", branch: "a", repos }).repos);
      writeFileSync(join(wt.dir, "wip.txt"), "wip\n");
      const bare = join(b.roots.repos, "app.git");
      sh(bare, "worktree", "lock", "--reason", "initializing", wt.dir);
      const out = ws.prepare({ seat: "a", branch: "a", repos });
      expect(entry(bare, wt.dir)).not.toContain("locked");
      expect(readFileSync(join(wt.dir, "wip.txt"), "utf8")).toBe("wip\n");
      expect(out.notes).toEqual([`unlocked ${wt.dir}; it was left locked by an earlier add`]);
    });
  });

  it("refuses a final worktree on another branch, naming both, and leaves it in place", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      ws.prepare({ seat: "a", branch: "other", repos });
      const final = join(b.roots.workspaces, "a", "app");
      let message = "";
      expect(
        codeOf(() => {
          try {
            ws.prepare({ seat: "a", branch: "mine", repos });
          } catch (err) {
            message = err instanceof Error ? err.message : "";
            throw err;
          }
        }),
      ).toBe("GIT_COMMAND_FAILED");
      expect(message).toBe(`${final} is a worktree on other, not mine`);
      expect(entry(join(b.roots.repos, "app.git"), final)).toContain("branch refs/heads/other");
    });
  });
});

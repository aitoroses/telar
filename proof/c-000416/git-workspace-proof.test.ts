import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { fakeFiles, fakeRead, type WorldPowers, type WorldProcessRequest } from "../src/spec.js";
import { GIT_WORKSPACE_GRANT, GitWorkspaceError, gitWorkspace } from "../src/std.js";
import { withScratchDir } from "./telar-bin.js";

const GIT_ENV = {
  ...process.env,
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_NOSYSTEM: "1",
  GIT_AUTHOR_NAME: "t",
  GIT_AUTHOR_EMAIL: "t@example.com",
  GIT_COMMITTER_NAME: "t",
  GIT_COMMITTER_EMAIL: "t@example.com",
};

function sh(cwd: string, ...args: string[]): string {
  return execFileSync("git", args, { cwd, env: GIT_ENV, encoding: "utf8" }).trim();
}

interface Entry {
  readonly path: string;
  readonly branch: string | null;
  readonly locked: boolean;
}

function entries(bare: string): Entry[] {
  return sh(bare, "worktree", "list", "--porcelain")
    .split(/\n\n+/)
    .map((block) => {
      const lines = block.split("\n");
      const path = (lines.find((l) => l.startsWith("worktree ")) ?? "").slice("worktree ".length);
      const b = lines.find((l) => l.startsWith("branch "));
      return {
        path,
        branch: b === undefined ? null : b.slice("branch ".length),
        locked: lines.some((l) => l === "locked" || l.startsWith("locked ")),
      };
    });
}

function setup(dir: string) {
  const root = realpathSync(dir);
  const roots = { repos: join(root, "repos"), workspaces: join(root, "workspaces") };
  mkdirSync(roots.repos);
  mkdirSync(roots.workspaces);
  const origin = join(root, "origins", "app");
  mkdirSync(origin, { recursive: true });
  sh(origin, "init", "-q", "-b", "main");
  sh(origin, "commit", "-q", "--allow-empty", "-m", "first");
  const calls: WorldProcessRequest[] = [];
  const powers: WorldPowers = {
    roots: {},
    files: fakeFiles(),
    read: fakeRead(),
    network: () => {
      throw new Error("unexpected network call");
    },
    process: (req) => {
      calls.push(req);
      const cwd = req.cwd ?? "";
      const inside = [roots.repos, roots.workspaces].some(
        (r) => cwd === r || cwd.startsWith(`${r}/`),
      );
      if (!inside) throw new Error(`CWD_OUTSIDE_ROOTS ${cwd}`);
      const startedAt = new Date().toISOString();
      const out = spawnSync(req.executable, [...(req.args ?? [])], {
        cwd,
        env: GIT_ENV,
        input: req.stdin ?? "",
        encoding: "utf8",
      });
      return {
        exitCode: out.status ?? 1,
        stdout: out.stdout,
        stderr: out.stderr,
        startedAt,
        endedAt: new Date().toISOString(),
      };
    },
  };
  const ws = gitWorkspace(powers, roots);
  const repos = [{ id: "app", url: origin, base: "main" }];
  const bare = join(roots.repos, "app.git");
  const seatDir = join(roots.workspaces, "a");
  const final = join(seatDir, "app");
  const staging = join(seatDir, ".adding-app");
  const prepare = () => ws.prepare({ seat: "a", branch: "seat/a", repos });
  const warm = () => ws.prepare({ seat: "warm", branch: "seat/warm", repos });
  return { roots, calls, ws, repos, bare, seatDir, final, staging, prepare, warm };
}

function expectFinalOnSeatBranch(bare: string, final: string): void {
  const e = entries(bare).find((x) => x.path === final);
  expect(e?.branch).toBe("refs/heads/seat/a");
  expect(e?.locked).toBe(false);
  expect(sh(final, "branch", "--show-current")).toBe("seat/a");
}

function expectNoStagingEntry(bare: string, staging: string): void {
  expect(entries(bare).some((e) => e.path === staging)).toBe(false);
}

const allowed = (c: WorldProcessRequest): boolean =>
  GIT_WORKSPACE_GRANT.some(
    (g) =>
      g.executable === c.executable && (g.argsPrefix ?? []).every((arg, i) => c.args?.[i] === arg),
  );

function expectCallsWithinContract(
  calls: readonly WorldProcessRequest[],
  roots: { repos: string; workspaces: string },
): void {
  expect(calls.filter((c) => !allowed(c))).toEqual([]);
  for (const c of calls) {
    expect(c.args ?? []).not.toContain("-C");
    const cwd = c.cwd ?? "";
    expect(cwd.startsWith(roots.repos) || cwd.startsWith(roots.workspaces)).toBe(true);
  }
  const adds = calls.filter(
    (c) => c.executable === "git" && c.args?.[0] === "worktree" && c.args[1] === "add",
  );
  for (const a of adds) {
    const target = (a.args ?? []).find((x) => x.startsWith(roots.workspaces));
    expect(target).toMatch(/\/\.adding-app$/);
  }
}

describe("c-000416 proof: a seat's worktree is only ever a complete worktree", () => {
  it("P1 killed add: a locked 'initializing' .adding-<id> leftover is cleared and the final path is a worktree on the seat branch", () => {
    withScratchDir("proof-416-", (dir) => {
      const b = setup(dir);
      b.warm();
      mkdirSync(b.seatDir, { recursive: true });
      sh(
        b.bare,
        "worktree",
        "add",
        "--lock",
        "--reason",
        "initializing",
        "-b",
        "seat/a",
        "--",
        b.staging,
        "origin/main",
      );
      b.calls.length = 0;
      const out = b.prepare();
      expect(out.repos.map((r) => r.dir)).toEqual([b.final]);
      expectFinalOnSeatBranch(b.bare, b.final);
      expectNoStagingEntry(b.bare, b.staging);
      expectCallsWithinContract(b.calls, b.roots);
    });
  });

  it("P2 killed before git registered the add: a .adding-<id> directory with no entry does not block prepare", () => {
    withScratchDir("proof-416-", (dir) => {
      const b = setup(dir);
      b.warm();
      mkdirSync(b.staging, { recursive: true });
      writeFileSync(join(b.staging, "half.txt"), "half");
      b.prepare();
      expectFinalOnSeatBranch(b.bare, b.final);
      expectNoStagingEntry(b.bare, b.staging);
      expectCallsWithinContract(b.calls, b.roots);
    });
  });

  it("P3 killed between add and move: a complete unlocked .adding-<id> on the seat branch converges to the final path", () => {
    withScratchDir("proof-416-", (dir) => {
      const b = setup(dir);
      b.warm();
      mkdirSync(b.seatDir, { recursive: true });
      sh(b.bare, "worktree", "add", "-b", "seat/a", "--", b.staging, "origin/main");
      b.prepare();
      expectFinalOnSeatBranch(b.bare, b.final);
      expectNoStagingEntry(b.bare, b.staging);
      const again = b.prepare();
      expect(again.notes).toEqual([]);
      expectFinalOnSeatBranch(b.bare, b.final);
    });
  });

  it("P4 orphan final path: a directory with no worktree entry is moved aside to <id>.orphan-<UTC> with its files intact, and a fresh worktree is prepared", () => {
    withScratchDir("proof-416-", (dir) => {
      const b = setup(dir);
      b.warm();
      mkdirSync(b.final, { recursive: true });
      writeFileSync(join(b.final, "keep.txt"), "orphan bytes\n");
      const out = b.prepare();
      const aside = readdirSync(b.seatDir).filter((n) => n.startsWith("app.orphan-"));
      expect(aside).toHaveLength(1);
      expect(aside[0]).toMatch(/^app\.orphan-[0-9TZ:.-]+$/);
      expect(readFileSync(join(b.seatDir, aside[0] ?? "", "keep.txt"), "utf8")).toBe(
        "orphan bytes\n",
      );
      expectFinalOnSeatBranch(b.bare, b.final);
      expect(existsSync(join(b.final, "keep.txt"))).toBe(false);
      expect(out.notes).toHaveLength(1);
      expect(out.notes[0]).toContain(b.final);
      expectCallsWithinContract(b.calls, b.roots);
    });
  });

  it("P5 locked final path: prepare unlocks it, keeps it, and its untracked file survives", () => {
    withScratchDir("proof-416-", (dir) => {
      const b = setup(dir);
      const first = b.prepare();
      expect(first.notes).toEqual([]);
      writeFileSync(join(b.final, "untracked.txt"), "wip\n");
      sh(b.bare, "worktree", "lock", "--reason", "initializing", b.final);
      const head = sh(b.final, "rev-parse", "HEAD");
      const out = b.prepare();
      expectFinalOnSeatBranch(b.bare, b.final);
      expect(readFileSync(join(b.final, "untracked.txt"), "utf8")).toBe("wip\n");
      expect(sh(b.final, "rev-parse", "HEAD")).toBe(head);
      expect(out.notes).toHaveLength(1);
      expect(out.notes[0]).toContain(b.final);
      expect(readdirSync(b.seatDir).filter((n) => n.includes("orphan"))).toEqual([]);
      expectCallsWithinContract(b.calls, b.roots);
    });
  });

  it("P6 final entry on another branch: prepare throws GIT_COMMAND_FAILED naming both branches and leaves that worktree in place", () => {
    withScratchDir("proof-416-", (dir) => {
      const b = setup(dir);
      b.warm();
      mkdirSync(b.seatDir, { recursive: true });
      sh(b.bare, "worktree", "add", "-b", "elsewhere", "--", b.final, "origin/main");
      writeFileSync(join(b.final, "mine.txt"), "x\n");
      let err: unknown;
      try {
        b.prepare();
      } catch (e) {
        err = e;
      }
      expect(err).toBeInstanceOf(GitWorkspaceError);
      expect((err as GitWorkspaceError).code).toBe("GIT_COMMAND_FAILED");
      expect((err as Error).message).toContain("elsewhere");
      expect((err as Error).message).toContain("seat/a");
      const e = entries(b.bare).find((x) => x.path === b.final);
      expect(e?.branch).toBe("refs/heads/elsewhere");
      expect(readFileSync(join(b.final, "mine.txt"), "utf8")).toBe("x\n");
      expect(readdirSync(b.seatDir).filter((n) => n.includes("orphan"))).toEqual([]);
    });
  });

  it("P7 grant: GIT_WORKSPACE_GRANT allows mv with '--' and no rm; prepare and remove stay within it", () => {
    withScratchDir("proof-416-", (dir) => {
      expect(
        GIT_WORKSPACE_GRANT.some(
          (g) => g.executable === "mv" && (g.argsPrefix ?? [])[0] === "--",
        ),
      ).toBe(true);
      expect(GIT_WORKSPACE_GRANT.some((g) => g.executable === "rm")).toBe(false);
      const b = setup(dir);
      b.warm();
      mkdirSync(b.final, { recursive: true });
      writeFileSync(join(b.final, "keep.txt"), "x");
      b.prepare();
      b.ws.remove({ seat: "a", repos: ["app"] });
      expect(b.calls.some((c) => c.executable === "mv")).toBe(true);
      expect(b.calls.some((c) => c.executable === "rm")).toBe(false);
      expectCallsWithinContract(b.calls, b.roots);
      expect(existsSync(b.final)).toBe(false);
    });
  });
});

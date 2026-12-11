import { execFileSync, spawnSync } from "node:child_process";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import {
  PowerError,
  fakeFiles,
  fakeRead,
  type WorldPowers,
  type WorldProcessRequest,
} from "../src/spec.js";
import {
  GIT_WORKSPACE_GRANT,
  GIT_WORKSPACE_LOCK_REF,
  GitWorkspaceError,
  gitWorkspace,
  type GitWorkspaceRoots,
} from "../src/std.js";
import { withScratchDir } from "./telar-bin.js";

const TEST_NOW = "2026-12-06T10:15:00.000Z";
const TEST_STALE = "2026-12-06T10:04:00.000Z";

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

interface Box {
  readonly roots: GitWorkspaceRoots;
  readonly origin: (name: string) => string;
  readonly calls: WorldProcessRequest[];
  readonly removeDirCalls: { readonly root: string; readonly path: string }[];
  readonly powers: WorldPowers;
}

/** A process + files power that runs real git and real root-contained removeDir under granted roots. */
function box(dir: string, extraRoots: Readonly<Record<string, string>> = {}): Box {
  const root = realpathSync(dir);
  const roots = { repos: join(root, "repos"), workspaces: join(root, "workspaces") };
  mkdirSync(roots.repos);
  mkdirSync(roots.workspaces);
  const grantedRoots: Readonly<Record<string, string>> = {
    repos: roots.repos,
    workspaces: roots.workspaces,
    ...extraRoots,
  };
  const calls: WorldProcessRequest[] = [];
  const removeDirCalls: { readonly root: string; readonly path: string }[] = [];
  const memFiles = fakeFiles();
  const origin = (name: string) => {
    const path = join(root, "origins", name);
    if (!existsSync(path)) {
      mkdirSync(path, { recursive: true });
      sh(path, "init", "-q", "-b", "main");
      sh(path, "commit", "-q", "--allow-empty", "-m", "first");
    }
    return path;
  };
  const powers: WorldPowers = {
    roots: grantedRoots,
    files: {
      read: (r, p) => memFiles.read(r, p),
      write: (r, p, c) => memFiles.write(r, p, c),
      remove: (r, p) => memFiles.remove(r, p),
      mode: (r) =>
        r === "config" || r === "artifacts" || grantedRoots[r] === undefined
          ? undefined
          : "read-write",
      removeDir: (r, p) => {
        removeDirCalls.push({ root: r, path: p });
        const rootDir = r === "config" || r === "artifacts" ? undefined : grantedRoots[r];
        if (rootDir === undefined) throw new PowerError("GRANT_REFUSED", `root ${r} not granted`);
        if (p.length === 0 || p === "." || p.startsWith("/") || p.split("/").includes("..")) {
          throw new PowerError("GRANT_REFUSED", `path escapes granted root: ${p}`);
        }
        const target = join(rootDir, p);
        if (!existsSync(target)) return false;
        if (lstatSync(target).isSymbolicLink()) {
          throw new PowerError("GRANT_REFUSED", `symlink rejected: ${p}`);
        }
        rmSync(target, { recursive: true, force: true });
        return true;
      },
    },
    read: fakeRead(),
    network: () => {
      throw new Error("unexpected network call");
    },
    process: (req) => {
      calls.push(req);
      const cwd = req.cwd ?? "";
      const inside = Object.entries(grantedRoots).some(
        ([name, r]) => name !== "artifacts" && (cwd === r || cwd.startsWith(`${r}/`)),
      );
      if (!inside) throw new Error(`CWD_OUTSIDE_ROOTS ${cwd}`);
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
        startedAt: TEST_NOW,
        endedAt: TEST_NOW,
      };
    },
  };
  return { roots, origin, calls, removeDirCalls, powers };
}

function codeOf(fn: () => unknown): string {
  try {
    fn();
  } catch (err) {
    if (err instanceof GitWorkspaceError) return err.code;
    throw err;
  }
  throw new Error("expected a GitWorkspaceError");
}

function only<T>(items: readonly T[]): T {
  const [item] = items;
  if (items.length !== 1 || item === undefined)
    throw new Error(`expected one item, got ${String(items.length)}`);
  return item;
}

const allowed = (c: WorldProcessRequest): boolean =>
  GIT_WORKSPACE_GRANT.some(
    (g) =>
      g.executable === c.executable && (g.argsPrefix ?? []).every((arg, i) => c.args?.[i] === arg),
  );

function head(dir: string, ref = "HEAD"): string {
  return sh(dir, "rev-parse", ref);
}

function entry(bare: string, path: string): string | undefined {
  return sh(bare, "worktree", "list", "--porcelain")
    .split("\n\n")
    .find((block) => block.startsWith(`worktree ${path}\n`));
}

function plantLock(repoGitDir: string, seat: string, at: string): void {
  const blob = execFileSync("git", ["hash-object", "-w", "--stdin"], {
    cwd: repoGitDir,
    env: GIT_ENV,
    input: JSON.stringify({ seat, at }),
    encoding: "utf8",
  }).trim();
  sh(repoGitDir, "update-ref", GIT_WORKSPACE_LOCK_REF, blob, "");
}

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

      plantLock(bare, "other", TEST_NOW);
      expect(codeOf(() => ws.prepare({ seat: "a", branch: "a", repos }))).toBe("WORKSPACE_BUSY");
      expect(head(bare, "refs/remotes/origin/main")).not.toBe(head(b.origin("app")));
      sh(bare, "update-ref", "-d", GIT_WORKSPACE_LOCK_REF);

      plantLock(bare, "crashed", TEST_STALE);
      ws.prepare({ seat: "a", branch: "a", repos });
      expect(head(bare, "refs/remotes/origin/main")).toBe(head(b.origin("app")));
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", GIT_WORKSPACE_LOCK_REF], {
          cwd: bare,
        }).status,
      ).toBe(1);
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
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", GIT_WORKSPACE_LOCK_REF], {
          cwd: bare,
        }).status,
      ).toBe(1);
    });
  });

  it("removes worktrees, assigned branch, and seat directory; a second remove is a no-op", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const wt = only(ws.prepare({ seat: "a", branch: "seat/a", repos }).repos);
      const bare = join(b.roots.repos, "app.git");
      writeFileSync(join(wt.dir, "f.txt"), "x");
      sh(wt.dir, "add", "f.txt");
      sh(wt.dir, "commit", "-q", "-m", "seat work");
      ws.remove({ seat: "a", repos: ["app", "never-prepared"] });
      expect(existsSync(wt.dir)).toBe(false);
      expect(existsSync(join(b.roots.workspaces, "a"))).toBe(false);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/a"], { cwd: bare })
          .status,
      ).not.toBe(0);
      expect(
        spawnSync("git", ["config", "--get", "telar-workspace.a.branch"], { cwd: bare }).status,
      ).not.toBe(0);
      ws.remove({ seat: "a", repos: ["app"] });
      expect(existsSync(join(b.roots.workspaces, "a"))).toBe(false);
    });
  });

  it("removes locked dirty worktrees, +adding leftovers, +orphan dirs, untracked files, and symlinks without touching targets", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const outside = join(dir, "outside");
      mkdirSync(outside);
      writeFileSync(join(outside, "precious.txt"), "keep");
      const wt = only(ws.prepare({ seat: "s1", branch: "seat/s1", repos }).repos);
      const bare = join(b.roots.repos, "app.git");
      const seatDir = join(b.roots.workspaces, "s1");
      writeFileSync(join(wt.dir, "dirty.txt"), "dirty");
      sh(bare, "worktree", "lock", "--reason", "held", wt.dir);
      sh(
        bare,
        "worktree",
        "add",
        "--lock",
        "--reason",
        "init",
        "--detach",
        join(seatDir, "+adding-app"),
        "origin/main",
      );
      mkdirSync(join(seatDir, "app+orphan-20261206T101500Z", "nested"), { recursive: true });
      writeFileSync(join(seatDir, "app+orphan-20261206T101500Z", "nested", "o.txt"), "orphan");
      writeFileSync(join(seatDir, "notes.txt"), "stray");
      symlinkSync(outside, join(seatDir, "to-outside"));
      ws.remove({ seat: "s1", repos: ["app"] });
      expect(existsSync(seatDir)).toBe(false);
      expect(entry(bare, wt.dir)).toBeUndefined();
      expect(entry(bare, join(seatDir, "+adding-app"))).toBeUndefined();
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s1"], { cwd: bare })
          .status,
      ).not.toBe(0);
      expect(readFileSync(join(outside, "precious.txt"), "utf8")).toBe("keep");
    });
  });

  it("deletes only the assigned branch when a seat switched branches or detached HEAD", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const bare = join(b.roots.repos, "app.git");

      const wt1 = only(ws.prepare({ seat: "s1", branch: "seat/s1", repos }).repos);
      sh(wt1.dir, "checkout", "-q", "-b", "other-keep");
      ws.remove({ seat: "s1", repos: ["app"] });
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s1"], { cwd: bare })
          .status,
      ).not.toBe(0);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/other-keep"], {
          cwd: bare,
        }).status,
      ).toBe(0);

      const wt2 = only(ws.prepare({ seat: "s2", branch: "seat/s2", repos }).repos);
      sh(wt2.dir, "checkout", "-q", "--detach", "HEAD");
      ws.remove({ seat: "s2", repos: ["app"] });
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s2"], { cwd: bare })
          .status,
      ).not.toBe(0);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/other-keep"], {
          cwd: bare,
        }).status,
      ).toBe(0);

      const wt3 = only(ws.prepare({ seat: "s3", branch: "seat/s3", repos }).repos);
      sh(bare, "config", "--unset-all", "telar-workspace.s3.branch");
      sh(wt3.dir, "checkout", "-q", "--detach", "HEAD");
      ws.remove({ seat: "s3", repos: ["app"], branch: "seat/s3" });
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s3"], { cwd: bare })
          .status,
      ).not.toBe(0);
    });
  });

  it("keeps the assigned branch when it is checked out in another worktree", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const wt = only(ws.prepare({ seat: "s2", branch: "seat/s2", repos }).repos);
      const bare = join(b.roots.repos, "app.git");
      const elsewhere = join(dir, "elsewhere");
      sh(bare, "worktree", "add", "-q", "-f", elsewhere, "seat/s2");
      ws.remove({ seat: "s2", repos: ["app"] });
      expect(existsSync(wt.dir)).toBe(false);
      expect(existsSync(join(b.roots.workspaces, "s2"))).toBe(false);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s2"], { cwd: bare })
          .status,
      ).toBe(0);
      expect(existsSync(elsewhere)).toBe(true);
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
      expect(codeOf(() => ws.remove({ seat: "a", repos: ["app"], branch: "-bad" }))).toBe(
        "INVALID_REF",
      );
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
      sh(join(b.roots.repos, "app.git"), "worktree", "remove", "--force", final);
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
      expect(b.calls.some((c) => c.executable === "git" && c.args?.[0] === "branch")).toBe(true);
      expect(b.calls.some((c) => c.executable === "mv")).toBe(true);
      expect(b.removeDirCalls).toEqual([{ root: "workspaces", path: "a" }]);
      expect(b.calls.filter((c) => !allowed(c))).toEqual([]);
    });
  });

  it("prepares and removes a workspace subdirectory under a granted root including seat-private files", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const teamDir = join(b.roots.workspaces, "team");
      const ws = gitWorkspace(b.powers, { repos: b.roots.repos, workspaces: `${teamDir}/` });
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const out = ws.prepare({ seat: "s-000001", branch: "seat/s-000001", repos });
      expect(out.dir).toBe(join(teamDir, "s-000001"));
      writeFileSync(join(out.dir, "notes.txt"), "private\n");
      mkdirSync(join(teamDir, "s-000002"), { recursive: true });
      writeFileSync(join(teamDir, "s-000002", "keep.txt"), "keep\n");

      ws.remove({ seat: "s-000001", repos: ["app"] });
      expect(b.removeDirCalls).toEqual([{ root: "workspaces", path: "team/s-000001" }]);
      expect(existsSync(out.dir)).toBe(false);
      expect(existsSync(join(teamDir, "s-000002", "keep.txt"))).toBe(true);
      expect(entry(join(b.roots.repos, "app.git"), join(out.dir, "app"))).toBeUndefined();
      expect(sh(join(b.roots.repos, "app.git"), "branch", "--list", "seat/s-000001")).toBe("");
    });
  });

  it("binds prepare and remove to a custom writable granted root name", () => {
    withScratchDir("git-ws-", (dir) => {
      const workRoot = join(realpathSync(dir), "work");
      mkdirSync(workRoot);
      const b = box(dir, { work: workRoot });
      const ws = gitWorkspace(b.powers, { repos: b.roots.repos, workspaces: workRoot });
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const out = ws.prepare({ seat: "s-000009", branch: "seat/s-000009", repos });
      expect(out.dir).toBe(join(workRoot, "s-000009"));
      writeFileSync(join(out.dir, "scratch.txt"), "temp\n");

      ws.remove({ seat: "s-000009", repos: ["app"] });
      expect(b.removeDirCalls).toEqual([{ root: "work", path: "s-000009" }]);
      expect(existsSync(out.dir)).toBe(false);
    });
  });

  it("refuses unsupported workspace roots in both prepare and remove before modifying anything", () => {
    withScratchDir("git-ws-", (dir) => {
      const root = realpathSync(dir);
      const cfgDir = join(root, "cfg");
      const artDir = join(root, "art");
      const outside = join(root, "outside");
      mkdirSync(cfgDir);
      mkdirSync(artDir);
      mkdirSync(join(outside, "s-000001"), { recursive: true });
      writeFileSync(join(outside, "s-000001", "keep.txt"), "untouched\n");
      const b = box(dir, { config: cfgDir, artifacts: artDir });
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const badRoots = [
        outside,
        cfgDir,
        join(cfgDir, "sub"),
        artDir,
        join(artDir, "sub"),
        "relative/workspaces",
        `${b.roots.workspaces}/../outside`,
      ];
      for (const bad of badRoots) {
        const ws = gitWorkspace(b.powers, { repos: b.roots.repos, workspaces: bad });
        expect(codeOf(() => ws.prepare({ seat: "s-000001", branch: "seat/s-1", repos }))).toBe(
          "INVALID_ROOT",
        );
        expect(codeOf(() => ws.remove({ seat: "s-000001", repos: ["app"] }))).toBe("INVALID_ROOT");
      }
      expect(b.calls).toEqual([]);
      expect(b.removeDirCalls).toEqual([]);
      expect(readFileSync(join(outside, "s-000001", "keep.txt"), "utf8")).toBe("untouched\n");
    });
  });

  it("refuses a process root without a files write grant before any git call in prepare and remove", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const teamDir = join(b.roots.workspaces, "team");
      const prepared = gitWorkspace(b.powers, {
        repos: b.roots.repos,
        workspaces: teamDir,
      }).prepare({
        seat: "s-000001",
        branch: "seat/s-000001",
        repos,
      });
      const bare = join(b.roots.repos, "app.git");
      const cases = [
        { label: "absent files grant", files: fakeFiles({ roots: { other: {} } }) },
        {
          label: "read-only files grant",
          files: fakeFiles({ roots: { workspaces: {} }, readOnly: ["workspaces"] }),
        },
      ];
      for (const tc of cases) {
        const calls: WorldProcessRequest[] = [];
        const restricted: WorldPowers = {
          ...b.powers,
          files: tc.files,
          process: (req) => {
            calls.push(req);
            return b.powers.process(req);
          },
        };
        const ws = gitWorkspace(restricted, { repos: b.roots.repos, workspaces: teamDir });
        for (const run of [
          () => ws.prepare({ seat: "s-000002", branch: "seat/s-000002", repos }),
          () => ws.remove({ seat: "s-000001", repos: ["app"] }),
        ]) {
          let caught: unknown;
          try {
            run();
          } catch (err) {
            caught = err;
          }
          expect(caught, tc.label).toBeInstanceOf(PowerError);
          if (caught instanceof PowerError) {
            expect(caught.code, tc.label).toBe("GRANT_REFUSED");
          }
        }
        expect(calls, tc.label).toEqual([]);
      }
      expect(existsSync(join(teamDir, "s-000002"))).toBe(false);
      expect(existsSync(prepared.dir)).toBe(true);
      expect(entry(bare, join(prepared.dir, "app"))).toBeDefined();
      expect(sh(bare, "branch", "--list", "seat/s-000001")).toContain("seat/s-000001");
      expect(sh(bare, "config", "--get", "telar-workspace.s-000001.branch")).toBe("seat/s-000001");
    });
  });

  it("checks files grant mode without filesystem calls so files at the old probe path survive", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const teamDir = join(b.roots.workspaces, "team");
      const probePaths = [
        join(b.roots.workspaces, "+telar-workspace-write-check", "+"),
        join(teamDir, "+telar-workspace-write-check", "+"),
      ];
      for (const p of probePaths) {
        mkdirSync(join(p, ".."), { recursive: true });
        writeFileSync(p, "keep-me\n");
      }
      const removeCalls: { readonly root: string; readonly path: string }[] = [];
      const trackedPowers: WorldPowers = {
        ...b.powers,
        files: {
          ...b.powers.files,
          remove: (r, p) => {
            removeCalls.push({ root: r, path: p });
            return b.powers.files.remove(r, p);
          },
        },
      };
      const ws = gitWorkspace(trackedPowers, { repos: b.roots.repos, workspaces: teamDir });
      expect(codeOf(() => ws.prepare({ seat: "../bad", branch: "seat/bad", repos }))).toBe(
        "INVALID_SEGMENT",
      );
      ws.prepare({ seat: "s-000001", branch: "seat/s-000001", repos });
      ws.remove({ seat: "s-000001", repos: ["app"] });
      expect(removeCalls).toEqual([]);
      for (const p of probePaths) {
        expect(readFileSync(p, "utf8")).toBe("keep-me\n");
      }
    });
  });
});

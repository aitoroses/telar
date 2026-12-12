import { execFileSync, spawnSync } from "node:child_process";
import {
  chmodSync,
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
  fakeRead,
  type WorldFilesPower,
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
  readonly powers: WorldPowers;
}

interface BoxOptions {
  readonly grantedRoots?: Readonly<Record<string, string>>;
  readonly readOnlyRoots?: readonly string[];
  readonly workspacesPath?: string;
  readonly skipMkdirWorkspaces?: boolean;
}

const FIXED_NOW_ISO = "2026-12-12T00:00:00.000Z";
const FIXED_STALE_ISO = "2026-12-11T23:49:00.000Z";

function splitRel(raw: string, allowEmpty: boolean): readonly string[] {
  if (raw.startsWith("/")) {
    throw new PowerError("GRANT_REFUSED", `path escapes granted root: ${raw}`);
  }
  const parts: string[] = [];
  for (const seg of raw.split("/")) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") throw new PowerError("GRANT_REFUSED", `path escapes granted root: ${raw}`);
    parts.push(seg);
  }
  if (!allowEmpty && parts.length === 0) {
    throw new PowerError("GRANT_REFUSED", `path escapes granted root: ${raw}`);
  }
  return parts;
}

function checkPrefix(base: string, parts: readonly string[]): void {
  if (!existsSync(base)) return;
  if (lstatSync(base).isSymbolicLink()) {
    throw new PowerError("GRANT_REFUSED", `symlink rejected under granted root: ${base}`);
  }
  let cur = base;
  for (const part of parts) {
    cur = join(cur, part);
    let st;
    try {
      st = lstatSync(cur);
    } catch {
      return;
    }
    if (st.isSymbolicLink()) {
      throw new PowerError("GRANT_REFUSED", `symlink rejected under granted root: ${cur}`);
    }
    if (!st.isDirectory()) {
      throw new PowerError("FILES_ERROR", `not a directory under granted root: ${cur}`);
    }
  }
}

function makeWritable(dir: string): void {
  const st = lstatSync(dir);
  if (st.isSymbolicLink() || !st.isDirectory()) return;
  chmodSync(dir, st.mode | 0o700);
  for (const name of readdirSync(dir)) {
    makeWritable(join(dir, name));
  }
}

function realFiles(
  grantedRoots: Readonly<Record<string, string>>,
  readOnlyRoots: readonly string[] = [],
): WorldFilesPower {
  const ro = new Set<string>(["config", ...readOnlyRoots]);
  const resolveRoot = (root: string, write: boolean): string => {
    const base = grantedRoots[root];
    if (base === undefined) {
      throw new PowerError("GRANT_REFUSED", `root ${JSON.stringify(root)} is not granted`);
    }
    if (write && ro.has(root)) {
      throw new PowerError("GRANT_REFUSED", `root ${JSON.stringify(root)} is read-only`);
    }
    return base;
  };
  return {
    read: () => {
      throw new PowerError("GRANT_REFUSED", "read unused in box");
    },
    write: () => {
      throw new PowerError("GRANT_REFUSED", "write unused in box");
    },
    remove: () => {
      throw new PowerError("GRANT_REFUSED", "remove unused in box");
    },
    checkWritable(root: string, path?: string): void {
      const base = resolveRoot(root, true);
      const parts = path === undefined ? [] : splitRel(path, true);
      checkPrefix(base, parts);
    },
    removeDir(root: string, path: string): boolean {
      const base = resolveRoot(root, true);
      const parts = splitRel(path, false);
      checkPrefix(base, parts);
      const target = join(base, ...parts);
      if (!existsSync(target)) return false;
      makeWritable(target);
      rmSync(target, { recursive: true, force: true });
      return true;
    },
  };
}

/** A process power that runs real git and refuses a cwd outside the granted roots, as contained_cwd does. */
function box(dir: string, opts: BoxOptions = {}): Box {
  const root = realpathSync(dir);
  const workspaces = opts.workspacesPath ?? join(root, "workspaces");
  const roots = { repos: join(root, "repos"), workspaces };
  mkdirSync(roots.repos, { recursive: true });
  if (opts.skipMkdirWorkspaces !== true) {
    mkdirSync(roots.workspaces, { recursive: true });
  }
  const grantedRoots: Readonly<Record<string, string>> = opts.grantedRoots ?? {
    repos: roots.repos,
    workspaces: roots.workspaces,
  };
  const allowedCwds = Object.values(grantedRoots);
  const calls: WorldProcessRequest[] = [];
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
    files: realFiles(grantedRoots, opts.readOnlyRoots),
    read: fakeRead(),
    network: () => {
      throw new Error("unexpected network call");
    },
    process: (req) => {
      calls.push(req);
      const cwd = req.cwd ?? "";
      const inside = allowedCwds.some((r) => cwd === r || cwd.startsWith(`${r}/`));
      if (!inside) throw new Error(`CWD_OUTSIDE_ROOTS ${cwd}`);
      const startedAt = FIXED_NOW_ISO;
      const out = spawnSync(req.executable, [...(req.args ?? [])], {
        cwd,
        env: { ...GIT_ENV, ...req.env },
        input: req.stdin ?? "",
        encoding: "utf8",
      });
      return {
        exitCode: out.status ?? 1,
        stdout: out.stdout,
        stderr: out.stderr,
        startedAt,
        endedAt: FIXED_NOW_ISO,
      };
    },
  };
  return { roots, origin, calls, powers };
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

      plantLock(bare, "other", FIXED_NOW_ISO);
      expect(codeOf(() => ws.prepare({ seat: "a", branch: "a", repos }))).toBe("WORKSPACE_BUSY");
      expect(head(bare, "refs/remotes/origin/main")).not.toBe(head(b.origin("app")));
      sh(bare, "update-ref", "-d", GIT_WORKSPACE_LOCK_REF);

      plantLock(bare, "crashed", FIXED_STALE_ISO);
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

  it("removes worktrees, assigned branch, config key, and full seat workspace directory; a second remove is a no-op", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const prepared = ws.prepare({ seat: "a", branch: "seat/a", repos });
      const wt = only(prepared.repos);
      const bare = join(b.roots.repos, "app.git");
      const key = `telar-workspace.a:${wt.dir}.branch`;
      expect(sh(bare, "config", "--get", key)).toBe("seat/a");
      writeFileSync(join(wt.dir, "f.txt"), "x");
      sh(wt.dir, "add", "f.txt");
      sh(wt.dir, "commit", "-q", "-m", "seat work");
      mkdirSync(join(prepared.dir, "app+orphan-20261206T101500Z"), { recursive: true });
      writeFileSync(join(prepared.dir, "scratch.log"), "temp");
      ws.remove({ seat: "a", repos: ["app", "never-prepared"] });
      expect(existsSync(wt.dir)).toBe(false);
      expect(existsSync(prepared.dir)).toBe(false);
      expect(entry(bare, wt.dir)).toBeUndefined();
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/a"], { cwd: bare })
          .status,
      ).toBe(1);
      expect(spawnSync("git", ["config", "--get", key], { cwd: bare }).status).toBe(1);
      ws.remove({ seat: "a", repos: ["app"] });
      expect(existsSync(prepared.dir)).toBe(false);
    });
  });

  it("removes locked and dirty worktrees including leftover +adding staging", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const prepared = ws.prepare({ seat: "s1", branch: "seat/s1", repos });
      const wt = only(prepared.repos);
      const bare = join(b.roots.repos, "app.git");
      writeFileSync(join(wt.dir, "dirty.txt"), "uncommitted\n");
      sh(bare, "worktree", "lock", "--reason", "held", wt.dir);
      const staging = join(prepared.dir, "+adding-app");
      sh(bare, "worktree", "add", "--lock", "--detach", "--", staging, "origin/main");
      writeFileSync(join(staging, "partial.txt"), "dirty-staging\n");

      ws.remove({ seat: "s1", repos: ["app"] });
      expect(entry(bare, wt.dir)).toBeUndefined();
      expect(entry(bare, staging)).toBeUndefined();
      expect(existsSync(prepared.dir)).toBe(false);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s1"], { cwd: bare })
          .status,
      ).toBe(1);
      expect(
        spawnSync("git", ["config", "--get", `telar-workspace.s1:${wt.dir}.branch`], { cwd: bare })
          .status,
      ).toBe(1);
    });
  });

  it("keeps unrelated branch when switched or detached and skips assigned branch checked out elsewhere", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const bare = join(b.roots.repos, "app.git");

      const s1 = only(ws.prepare({ seat: "s1", branch: "seat/s1", repos }).repos);
      sh(s1.dir, "checkout", "-q", "-b", "unrelated");
      writeFileSync(join(s1.dir, "u.txt"), "keep\n");
      sh(s1.dir, "add", "u.txt");
      sh(s1.dir, "commit", "-q", "-m", "unrelated commit");
      ws.remove({ seat: "s1", repos: ["app"] });
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s1"], { cwd: bare })
          .status,
      ).toBe(1);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/unrelated"], {
          cwd: bare,
        }).status,
      ).toBe(0);
      expect(
        spawnSync("git", ["config", "--get", `telar-workspace.s1:${s1.dir}.branch`], { cwd: bare })
          .status,
      ).toBe(1);

      const s2 = only(ws.prepare({ seat: "s2", branch: "seat/s2", repos }).repos);
      sh(s2.dir, "checkout", "-q", "--detach");
      ws.remove({ seat: "s2", repos: ["app"] });
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s2"], { cwd: bare })
          .status,
      ).toBe(1);

      const s3 = only(ws.prepare({ seat: "s3", branch: "seat/s3", repos }).repos);
      sh(s3.dir, "checkout", "-q", "--detach");
      const otherWt = join(b.roots.workspaces, "s4", "app");
      sh(bare, "worktree", "add", "--quiet", "--", otherWt, "seat/s3");
      ws.remove({ seat: "s3", repos: ["app"] });
      expect(existsSync(join(b.roots.workspaces, "s3"))).toBe(false);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s3"], { cwd: bare })
          .status,
      ).toBe(0);
      expect(
        spawnSync("git", ["config", "--get", `telar-workspace.s3:${s3.dir}.branch`], { cwd: bare })
          .status,
      ).toBe(1);
      sh(bare, "worktree", "remove", "--force", "--", otherWt);

      const s5 = only(ws.prepare({ seat: "s5", branch: "seat/s5", repos }).repos);
      sh(bare, "config", "--unset-all", `telar-workspace.s5:${s5.dir}.branch`);
      ws.remove({ seat: "s5", repos: ["app"], branch: "seat/s5" });
      expect(existsSync(s5.dir)).toBe(false);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s5"], { cwd: bare })
          .status,
      ).toBe(1);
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
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/nested"], {
          cwd: bare,
        }).status,
      ).toBe(1);
      expect(
        spawnSync(
          "git",
          [
            "config",
            "--get",
            `telar-workspace.s-nested:${join(nestedWs, "s-nested", "app")}.branch`,
          ],
          { cwd: bare },
        ).status,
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
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/other"], {
          cwd: bare,
        }).status,
      ).toBe(0);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/current"], {
          cwd: bare,
        }).status,
      ).toBe(1);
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
        expect(
          spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/owned"], {
            cwd: bare,
          }).status,
        ).toBe(0);
        expect(
          spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/unrelated"], {
            cwd: bare,
          }).status,
        ).toBe(0);
        expect(sh(bare, "config", "--get", `telar-workspace.s-owned:${wtPath}.branch`)).toBe(
          "seat/owned",
        );
      }

      ws.remove({ seat: "s-owned", repos: ["first", "second"], branch: "seat/owned" });
      expect(existsSync(join(b.roots.workspaces, "s-owned"))).toBe(false);
      for (const bare of [bareFirst, bareSecond]) {
        expect(
          spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/owned"], {
            cwd: bare,
          }).status,
        ).toBe(1);
        expect(
          spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/unrelated"], {
            cwd: bare,
          }).status,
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
      expect(spawnSync("git", ["config", "--get", keyFirst], { cwd: bare }).status).toBe(1);
      expect(sh(bare, "config", "--get", keySecond)).toBe("seat/second");
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/first"], {
          cwd: bare,
        }).status,
      ).toBe(1);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/second"], {
          cwd: bare,
        }).status,
      ).toBe(0);

      wsSecond.remove({ seat: "s-dup", repos: ["app"], branch: "seat/second" });
      expect(existsSync(join(secondWs, "s-dup"))).toBe(false);
      expect(spawnSync("git", ["config", "--get", keySecond], { cwd: bare }).status).toBe(1);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/second"], {
          cwd: bare,
        }).status,
      ).toBe(1);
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
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/alias"], {
          cwd: bare,
        }).status,
      ).toBe(1);
    });
  });
});

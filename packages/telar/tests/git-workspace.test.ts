import { execFileSync, spawnSync } from "node:child_process";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  PowerError,
  fakeFiles,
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
  sharedCargoTargetConfig,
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

function cargoTargetOf(cwd: string): string {
  const env = { ...process.env };
  delete env["CARGO_TARGET_DIR"];
  const out = execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], {
    cwd,
    env,
    encoding: "utf8",
  });
  const parsed: unknown = JSON.parse(out);
  if (typeof parsed !== "object" || parsed === null) {
    throw new Error("expected object from cargo metadata");
  }
  const target: unknown = Reflect.get(parsed, "target_directory");
  if (typeof target !== "string") {
    throw new Error("expected string target_directory from cargo metadata");
  }
  return target;
}

interface Box {
  readonly roots: GitWorkspaceRoots;
  readonly origin: (name: string) => string;
  readonly calls: WorldProcessRequest[];
  readonly powers: WorldPowers;
}

function realFilesPower(workspacesRoot: string): WorldFilesPower {
  const resolveRel = (root: string, rel: string): string => {
    if (root !== "workspaces") {
      throw new PowerError("GRANT_REFUSED", `root ${JSON.stringify(root)} is not granted`);
    }
    if (rel.length === 0 || rel.startsWith("/") || rel === ".") {
      throw new PowerError("GRANT_REFUSED", `path escapes granted root: ${rel}`);
    }
    const target = resolve(workspacesRoot, rel);
    if (!target.startsWith(`${workspacesRoot}/`)) {
      throw new PowerError("GRANT_REFUSED", `path escapes granted root: ${rel}`);
    }
    return target;
  };
  return Object.freeze({
    read(root: string, rel: string): string | undefined {
      const target = resolveRel(root, rel);
      if (!existsSync(target)) return undefined;
      return readFileSync(target, "utf8");
    },
    write(root: string, rel: string, content: string): void {
      const target = resolveRel(root, rel);
      mkdirSync(dirname(target), { recursive: true });
      writeFileSync(target, content, "utf8");
    },
    remove(root: string, rel: string): boolean {
      const target = resolveRel(root, rel);
      if (!existsSync(target)) return false;
      unlinkSync(target);
      return true;
    },
    removeDir(root: string, rel: string): boolean {
      const target = resolveRel(root, rel);
      if (!existsSync(target)) return false;
      if (lstatSync(target).isSymbolicLink()) {
        throw new PowerError("GRANT_REFUSED", `symlink rejected under granted root: ${target}`);
      }
      rmSync(target, { recursive: true, force: true });
      return true;
    },
  });
}

/** A process power that runs real git and refuses a cwd outside the granted roots, as contained_cwd does. */
function box(dir: string, options: { readonly grantFiles?: boolean } = {}): Box {
  const root = realpathSync(dir);
  const roots = { repos: join(root, "repos"), workspaces: join(root, "workspaces") };
  mkdirSync(roots.repos);
  mkdirSync(roots.workspaces);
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
  const grantFiles = options.grantFiles ?? true;
  const powers: WorldPowers = {
    roots: { repos: roots.repos, workspaces: roots.workspaces },
    files: grantFiles ? realFilesPower(roots.workspaces) : fakeFiles({ roots: {} }),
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

      plantLock(bare, "other", new Date().toISOString());
      expect(codeOf(() => ws.prepare({ seat: "a", branch: "a", repos }))).toBe("WORKSPACE_BUSY");
      expect(head(bare, "refs/remotes/origin/main")).not.toBe(head(b.origin("app")));
      sh(bare, "update-ref", "-d", GIT_WORKSPACE_LOCK_REF);

      plantLock(bare, "crashed", new Date(Date.now() - 11 * 60 * 1000).toISOString());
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

  it("removes the worktrees and deletes the seat branch; a second remove is a no-op", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const wt = only(ws.prepare({ seat: "a", branch: "a", repos }).repos);
      writeFileSync(join(wt.dir, "f.txt"), "x");
      sh(wt.dir, "add", "f.txt");
      sh(wt.dir, "commit", "-q", "-m", "seat work");
      ws.remove({ seat: "a", repos: ["app", "never-prepared"] });
      expect(existsSync(wt.dir)).toBe(false);
      expect(existsSync(join(b.roots.workspaces, "a"))).toBe(false);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/a"], {
          cwd: join(b.roots.repos, "app.git"),
        }).status,
      ).toBe(1);
      ws.remove({ seat: "a", repos: ["app"] });
      expect(existsSync(join(b.roots.workspaces, "a"))).toBe(false);
    });
  });

  it("removes locked and dirty worktrees, orphan dirs, untracked files, and seat branch", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [
        { id: "app", url: b.origin("app"), base: "main" },
        { id: "lib", url: b.origin("lib"), base: "main" },
      ];
      const prepared = ws.prepare({ seat: "s-dirty", branch: "seat/s-dirty", repos });
      const appDir = join(prepared.dir, "app");
      const bareApp = join(b.roots.repos, "app.git");
      writeFileSync(join(appDir, "untracked.txt"), "dirty\n");
      sh(bareApp, "worktree", "lock", "--reason", "locked-seat", appDir);
      mkdirSync(join(prepared.dir, "app+orphan-20261211T000000Z"), { recursive: true });
      writeFileSync(join(prepared.dir, "app+orphan-20261211T000000Z", "stale.txt"), "orphan\n");
      writeFileSync(join(prepared.dir, "private.txt"), "private\n");

      ws.remove({ seat: "s-dirty", repos: ["app", "lib"] });
      expect(existsSync(prepared.dir)).toBe(false);
      expect(entry(bareApp, appDir)).toBeUndefined();
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/seat/s-dirty"], {
          cwd: bareApp,
        }).status,
      ).toBe(1);
    });
  });

  it("keeps the seat branch when it is checked out in another worktree", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      ws.prepare({ seat: "s1", branch: "shared-branch", repos });
      const bare = join(b.roots.repos, "app.git");
      const otherWt = join(b.roots.workspaces, "s2", "app");
      sh(bare, "worktree", "add", "--force", "--quiet", "--", otherWt, "shared-branch");

      ws.remove({ seat: "s1", repos: ["app"] });
      expect(existsSync(join(b.roots.workspaces, "s1"))).toBe(false);
      expect(
        spawnSync("git", ["rev-parse", "--verify", "--quiet", "refs/heads/shared-branch"], {
          cwd: bare,
        }).status,
      ).toBe(0);
    });
  });

  it("falls back to rmdir without files grant and throws when leftover files remain", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir, { grantFiles: false });
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      const clean = ws.prepare({ seat: "clean", branch: "clean", repos });
      ws.remove({ seat: "clean", repos: ["app"] });
      expect(existsSync(clean.dir)).toBe(false);
      expect(b.calls.some((c) => c.executable === "rmdir")).toBe(true);

      const messy = ws.prepare({ seat: "messy", branch: "messy", repos });
      writeFileSync(join(messy.dir, "leftover.txt"), "stuck\n");
      expect(codeOf(() => ws.remove({ seat: "messy", repos: ["app"] }))).toBe("GIT_COMMAND_FAILED");
      expect(existsSync(messy.dir)).toBe(true);
    });
  });

  it("writes sharedCargoTargetConfig idempotently and shares one cargo target_directory across two seats", () => {
    withScratchDir("git-ws-", (dir) => {
      const b = box(dir);
      const ws = gitWorkspace(b.powers, b.roots);
      const originDir = b.origin("crate");
      mkdirSync(join(originDir, "src"), { recursive: true });
      writeFileSync(
        join(originDir, "Cargo.toml"),
        '[package]\nname = "demo"\nversion = "0.1.0"\nedition = "2024"\n',
      );
      writeFileSync(join(originDir, "src", "lib.rs"), "");
      sh(originDir, "add", "Cargo.toml", "src/lib.rs");
      sh(originDir, "commit", "-q", "-m", "crate");

      expect(codeOf(() => sharedCargoTargetConfig(""))).toBe("INVALID_SEGMENT");
      const escaped = sharedCargoTargetConfig('/tmp/dir "q"\\x');
      expect(escaped[".cargo/config.toml"]).toBe('[build]\ntarget-dir = "/tmp/dir \\"q\\"\\\\x"\n');

      const sharedTarget = join(realpathSync(dir), "shared-cargo-target");
      const sharedFiles = sharedCargoTargetConfig(sharedTarget);
      const repos = [{ id: "crate", url: originDir, base: "main" }];
      const s1 = only(ws.prepare({ seat: "s1", branch: "seat/s1", repos, sharedFiles }).repos);
      const s2 = only(ws.prepare({ seat: "s2", branch: "seat/s2", repos, sharedFiles }).repos);

      const configPath = join(b.roots.workspaces, ".cargo", "config.toml");
      expect(readFileSync(configPath, "utf8")).toBe(
        `[build]\ntarget-dir = ${JSON.stringify(sharedTarget)}\n`,
      );
      expect(sh(s1.dir, "status", "--porcelain")).toBe("");
      expect(sh(s2.dir, "status", "--porcelain")).toBe("");

      expect(cargoTargetOf(s1.dir)).toBe(sharedTarget);
      expect(cargoTargetOf(s2.dir)).toBe(sharedTarget);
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
      const b = box(dir, { grantFiles: false });
      const ws = gitWorkspace(b.powers, b.roots);
      const repos = [{ id: "app", url: b.origin("app"), base: "main" }];
      mkdirSync(join(b.roots.workspaces, "a", "app"), { recursive: true });
      ws.prepare({ seat: "a", branch: "a", repos });
      plantLock(join(b.roots.repos, "app.git"), "crashed", "2000-01-01T00:00:00.000Z");
      ws.prepare({ seat: "a", branch: "a", repos });
      rmSync(join(b.roots.workspaces, "a", "app+orphan-"), { recursive: true, force: true });
      for (const name of readdirSync(join(b.roots.workspaces, "a"))) {
        if (name.startsWith("app+orphan-")) {
          rmSync(join(b.roots.workspaces, "a", name), { recursive: true, force: true });
        }
      }
      ws.remove({ seat: "a", repos: ["app"] });
      expect(b.calls.length).toBeGreaterThan(0);
      expect(b.calls.some((c) => c.executable === "rmdir")).toBe(true);
      expect(b.calls.some((c) => c.executable === "mv")).toBe(true);
      expect(b.calls.some((c) => c.executable === "git" && c.args?.[0] === "branch")).toBe(true);
      expect(b.calls.filter((c) => !allowed(c))).toEqual([]);
    });
  });
});

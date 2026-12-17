import { execFileSync, spawnSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  realpathSync,
  rmSync,
} from "node:fs";
import { join } from "node:path";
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
  type GitWorkspaceRoots,
} from "../src/std.js";
import { GIT_ENV } from "./telar-bin.js";

export function gitStatus(cwd: string, ...args: string[]): number | null {
  return spawnSync("git", args, { cwd, env: GIT_ENV }).status;
}

export function sh(cwd: string, ...args: string[]): string {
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

export const FIXED_NOW_ISO = "2026-12-12T00:00:00.000Z";
export const FIXED_STALE_ISO = "2026-12-11T23:49:00.000Z";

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
export function box(dir: string, opts: BoxOptions = {}): Box {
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

export function codeOf(fn: () => unknown): string {
  try {
    fn();
  } catch (err) {
    if (err instanceof GitWorkspaceError) return err.code;
    throw err;
  }
  throw new Error("expected a GitWorkspaceError");
}

export function only<T>(items: readonly T[]): T {
  const [item] = items;
  if (items.length !== 1 || item === undefined)
    throw new Error(`expected one item, got ${String(items.length)}`);
  return item;
}

export const allowed = (c: WorldProcessRequest): boolean =>
  GIT_WORKSPACE_GRANT.some(
    (g) =>
      g.executable === c.executable && (g.argsPrefix ?? []).every((arg, i) => c.args?.[i] === arg),
  );

export function head(dir: string, ref = "HEAD"): string {
  return sh(dir, "rev-parse", ref);
}

export function entry(bare: string, path: string): string | undefined {
  return sh(bare, "worktree", "list", "--porcelain")
    .split("\n\n")
    .find((block) => block.startsWith(`worktree ${path}\n`));
}

export function plantLock(repoGitDir: string, seat: string, at: string): void {
  const blob = execFileSync("git", ["hash-object", "-w", "--stdin"], {
    cwd: repoGitDir,
    env: GIT_ENV,
    input: JSON.stringify({ seat, at }),
    encoding: "utf8",
  }).trim();
  sh(repoGitDir, "update-ref", GIT_WORKSPACE_LOCK_REF, blob, "");
}

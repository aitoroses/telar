import { parseIsoUtc } from "../iso.js";
import { PowerError, type WorldPowers, type WorldProcessResult } from "../powers.js";
import type { ProcessGrantDecl } from "../types.js";

export type GitWorkspaceErrorCode =
  | "INVALID_SEGMENT"
  | "INVALID_REF"
  | "WORKSPACE_BUSY"
  | "GIT_COMMAND_FAILED";

export class GitWorkspaceError extends Error {
  override readonly name: string = "GitWorkspaceError";
  readonly code: GitWorkspaceErrorCode;

  constructor(code: GitWorkspaceErrorCode, message: string) {
    super(message);
    this.code = code;
  }
}

/** A repo a seat works in: `base` is the remote branch a new worktree starts from. */
export interface GitRepo {
  readonly id: string;
  readonly url: string;
  readonly base: string;
}

/** Absolute directories inside roots the host granted to the piece. */
export interface GitWorkspaceRoots {
  readonly repos: string;
  readonly workspaces: string;
}

export interface PreparedWorkspace {
  readonly dir: string;
  readonly repos: readonly { readonly id: string; readonly dir: string; readonly branch: string }[];
  /** One sentence per repair prepare made (an unlock or a move aside), in order; `[]` on a clean pass. */
  readonly notes: readonly string[];
}

export interface GitWorkspace {
  prepare(input: {
    readonly seat: string;
    readonly branch: string;
    readonly repos: readonly GitRepo[];
  }): PreparedWorkspace;
  remove(input: {
    readonly seat: string;
    readonly repos: readonly string[];
    readonly branch?: string;
  }): void;
}

const SUBCOMMANDS = [
  "init",
  "config",
  "fetch",
  "hash-object",
  "update-ref",
  "cat-file",
  "worktree",
  "rev-parse",
  "check-ref-format",
] as const;
type Subcommand = (typeof SUBCOMMANDS)[number] | "branch";

/** The process grants `gitWorkspace` needs: each `git` subcommand (`git branch -D` for assigned seat branch deletion), plus `test -e` and `mv --` to move a leftover directory aside. Seat directory removal uses `powers.files.removeDir`. */
export const GIT_WORKSPACE_GRANT: readonly ProcessGrantDecl[] = [
  ...SUBCOMMANDS.map((sub) => ({
    executable: "git",
    argsPrefix: [sub],
  })),
  { executable: "git", argsPrefix: ["branch", "-D"] },
  { executable: "test", argsPrefix: ["-e"] },
  { executable: "mv", argsPrefix: ["--"] },
];

export const GIT_WORKSPACE_LOCK_REF = "refs/telar-workspace/lock";
export const GIT_WORKSPACE_LOCK_STALE_MS: number = 10 * 60 * 1000;
const REMOTE_REFSPEC = "+refs/heads/*:refs/remotes/origin/*";

type Segment = string & { readonly __segment: true };
type Branch = string & { readonly __branch: true };

const isSegment = (value: string): value is Segment =>
  /^[A-Za-z0-9._-]+$/.test(value) && value !== "." && value !== ".." && !value.startsWith("-");

function segment(what: string, value: string): Segment {
  if (!isSegment(value)) {
    throw new GitWorkspaceError(
      "INVALID_SEGMENT",
      `${what} ${JSON.stringify(value)} must match [A-Za-z0-9._-]+, not start with "-", and not be "." or ".."`,
    );
  }
  return value;
}

function noOption(what: string, value: string): string {
  if (value.length === 0 || value.startsWith("-")) {
    throw new GitWorkspaceError(
      "INVALID_REF",
      `${what} ${JSON.stringify(value)} must be non-empty and not start with "-"`,
    );
  }
  return value;
}

function normalizeAbsPath(raw: string): string | undefined {
  if (!raw.startsWith("/")) return undefined;
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return undefined;
  }
  const parts: string[] = [];
  for (const seg of raw.split("/")) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") return undefined;
    parts.push(seg);
  }
  return `/${parts.join("/")}`;
}

function resolveWorkspaceRoot(
  roots: Readonly<Record<string, string>>,
  workspacesPath: string,
): { readonly rootKey: string; readonly prefix: string } {
  const wsPath = normalizeAbsPath(workspacesPath);
  if (wsPath === undefined) {
    throw new PowerError(
      "GRANT_REFUSED",
      `workspaces path ${JSON.stringify(workspacesPath)} must be an absolute path without ".." or control characters`,
    );
  }
  let best: { readonly rootKey: string; readonly prefix: string; readonly len: number } | undefined;
  for (const [key, rawRoot] of Object.entries(roots)) {
    if (key === "config" || key === "artifacts") continue;
    const rootPath = normalizeAbsPath(rawRoot);
    if (rootPath === undefined) continue;
    const matches = wsPath === rootPath || rootPath === "/" || wsPath.startsWith(`${rootPath}/`);
    if (matches && (best === undefined || rootPath.length > best.len)) {
      const prefix =
        wsPath === rootPath ? "" : wsPath.slice(rootPath === "/" ? 1 : rootPath.length + 1);
      best = { rootKey: key, prefix, len: rootPath.length };
    }
  }
  if (best === undefined) {
    throw new PowerError(
      "GRANT_REFUSED",
      `workspaces path ${JSON.stringify(workspacesPath)} is not inside a granted writable root`,
    );
  }
  return { rootKey: best.rootKey, prefix: best.prefix };
}

interface Lock {
  readonly seat: string;
  readonly at: string;
}

function parseLock(text: string): Lock | undefined {
  try {
    const v: unknown = JSON.parse(text);
    if (typeof v !== "object" || v === null) return undefined;
    const seat: unknown = Reflect.get(v, "seat");
    const at: unknown = Reflect.get(v, "at");
    return typeof seat === "string" && typeof at === "string" ? { seat, at } : undefined;
  } catch {
    return undefined;
  }
}

function isStale(lock: Lock | undefined, now: string): boolean {
  const held = lock === undefined ? undefined : parseIsoUtc(lock.at);
  const at = parseIsoUtc(now);
  return held === undefined || at === undefined || at - held > GIT_WORKSPACE_LOCK_STALE_MS;
}

interface WorktreeEntry {
  readonly path: string;
  readonly branch: string | undefined;
  readonly locked: boolean;
}

function parseWorktrees(porcelainZ: string): readonly WorktreeEntry[] {
  return porcelainZ
    .split("\0\0")
    .map((block) => block.split("\0"))
    .flatMap((lines) => {
      const path = lines.find((l) => l.startsWith("worktree "))?.slice("worktree ".length);
      const branch = lines.find((l) => l.startsWith("branch "))?.slice("branch ".length);
      const locked = lines.some((l) => l === "locked" || l.startsWith("locked "));
      return path === undefined ? [] : [{ path, branch, locked }];
    });
}

function keepFinal(final: WorktreeEntry, branch: Branch): void {
  if (final.branch === `refs/heads/${branch}`) return;
  const on = final.branch?.replace(/^refs\/heads\//, "") ?? "a detached HEAD";
  throw new GitWorkspaceError(
    "GIT_COMMAND_FAILED",
    `${final.path} is a worktree on ${on}, not ${branch}`,
  );
}

const branchConfigKey = (seat: Segment, path: string) => `telar-workspace.${seat}:${path}.branch`;

function configErr(out: WorldProcessResult): GitWorkspaceError {
  return new GitWorkspaceError(
    "GIT_COMMAND_FAILED",
    `git config failed (exit ${String(out.exitCode)}): ${out.stderr.trim()}`,
  );
}

/** Gives each seat its own worktree of one or more repos, under `roots`, through `powers.process` and `powers.files`. */
export function gitWorkspace(powers: WorldPowers, roots: GitWorkspaceRoots): GitWorkspace {
  let lastAt = "";
  const reposRoot = normalizeAbsPath(roots.repos) ?? roots.repos;
  const workspacesRoot = normalizeAbsPath(roots.workspaces) ?? roots.workspaces;

  const run = (cwd: string, sub: Subcommand, args: readonly string[], stdin?: string) => {
    const out: WorldProcessResult = powers.process({
      executable: "git",
      args: [sub, ...args],
      cwd,
      ...(stdin !== undefined ? { stdin } : {}),
    });
    lastAt = out.startedAt;
    return out;
  };
  const git = (cwd: string, sub: Subcommand, args: readonly string[], stdin?: string): string => {
    const out = run(cwd, sub, args, stdin);
    if (out.exitCode !== 0) {
      throw new GitWorkspaceError(
        "GIT_COMMAND_FAILED",
        `git ${sub} failed (exit ${String(out.exitCode)}): ${out.stderr.trim()}`,
      );
    }
    return out.stdout.trim();
  };

  const isBranch = (value: string): value is Branch => {
    const out = run(reposRoot, "check-ref-format", ["--branch", value]);
    return out.exitCode === 0 && out.stdout.trim() === value;
  };
  const branchName = (what: string, value: string): Branch => {
    const candidate = noOption(what, value);
    if (!isBranch(candidate)) {
      throw new GitWorkspaceError(
        "INVALID_REF",
        `${what} ${JSON.stringify(value)} is not a branch name`,
      );
    }
    return candidate;
  };

  const resolveSeatTarget = (seat: Segment) => {
    const { rootKey, prefix } = resolveWorkspaceRoot(powers.roots, roots.workspaces);
    return { rootKey, seatRel: prefix === "" ? seat : `${prefix}/${seat}` };
  };

  const repoDir = (id: Segment) => `${reposRoot}/${id}.git`;
  const worktreeDir = (seat: Segment, id: Segment) => `${workspacesRoot}/${seat}/${id}`;
  const stagingDir = (seat: Segment, id: Segment) => `${workspacesRoot}/${seat}/+adding-${id}`;

  const ensureRepo = (id: Segment, url: string) => {
    git(reposRoot, "init", ["--quiet", "--bare", "--", `${id}.git`]);
    git(repoDir(id), "config", ["--", "remote.origin.url", url]);
    git(repoDir(id), "config", ["--", "remote.origin.fetch", REMOTE_REFSPEC]);
  };

  const acquire = (dir: string, seat: Segment): string => {
    let failure = "";
    for (let attempt = 0; attempt < 2; attempt += 1) {
      const blob = git(dir, "hash-object", ["-w", "--stdin"], JSON.stringify({ seat, at: lastAt }));
      const created = run(dir, "update-ref", [GIT_WORKSPACE_LOCK_REF, blob, ""]);
      if (created.exitCode === 0) return blob;
      failure = created.stderr.trim();
      const held = run(dir, "rev-parse", ["--verify", "--quiet", GIT_WORKSPACE_LOCK_REF]);
      if (held.exitCode !== 0) continue;
      const holder = held.stdout.trim();
      const lock = parseLock(git(dir, "cat-file", ["blob", holder]));
      if (!isStale(lock, lastAt)) {
        throw new GitWorkspaceError(
          "WORKSPACE_BUSY",
          `${dir} is fetching for seat ${lock?.seat ?? "?"} since ${lock?.at ?? "?"}; call again on the next pass`,
        );
      }
      run(dir, "update-ref", ["-d", GIT_WORKSPACE_LOCK_REF, holder]);
    }
    throw new GitWorkspaceError("GIT_COMMAND_FAILED", `git update-ref failed: ${failure}`);
  };

  const fetch = (id: Segment, seat: Segment) => {
    const dir = repoDir(id);
    const blob = acquire(dir, seat);
    try {
      git(dir, "fetch", ["--quiet", "--prune", "origin"]);
    } finally {
      run(dir, "update-ref", ["-d", GIT_WORKSPACE_LOCK_REF, blob]);
    }
  };

  const worktrees = (id: Segment) => {
    const out = run(repoDir(id), "worktree", ["list", "--porcelain", "-z"]);
    if (out.exitCode !== 0) {
      throw new GitWorkspaceError(
        "GIT_COMMAND_FAILED",
        `git worktree failed (exit ${String(out.exitCode)}): ${out.stderr.trim()}`,
      );
    }
    return parseWorktrees(out.stdout);
  };

  const resolvePath = (bareDir: string, rawPath: string, cache: Map<string, string>): string => {
    const normalized = normalizeAbsPath(rawPath) ?? rawPath;
    const hit = cache.get(normalized);
    if (hit !== undefined) return hit;
    if (!normalized.startsWith("/")) {
      cache.set(normalized, normalized);
      return normalized;
    }
    const parts = normalized.split("/").filter((seg) => seg.length > 0);
    for (let len = parts.length; len >= 0; len -= 1) {
      const prefix = len === 0 ? "/" : `/${parts.slice(0, len).join("/")}`;
      let realPrefix = cache.get(prefix);
      if (realPrefix === undefined) {
        const out = powers.process({
          executable: "git",
          args: ["rev-parse", "--show-toplevel"],
          cwd: bareDir,
          env: { GIT_DIR: bareDir, GIT_WORK_TREE: prefix },
        });
        lastAt = out.startedAt;
        if (out.exitCode !== 0) continue;
        const parsed = normalizeAbsPath(out.stdout.trim());
        if (parsed === undefined) continue;
        realPrefix = parsed;
        cache.set(prefix, realPrefix);
      }
      const suffix = parts.slice(len);
      const joined =
        suffix.length === 0
          ? realPrefix
          : realPrefix === "/"
            ? `/${suffix.join("/")}`
            : `${realPrefix}/${suffix.join("/")}`;
      const resolved = normalizeAbsPath(joined) ?? joined;
      cache.set(normalized, resolved);
      return resolved;
    }
    cache.set(normalized, normalized);
    return normalized;
  };

  const entryAt = (
    bareDir: string,
    listed: readonly WorktreeEntry[],
    path: string,
    cache: Map<string, string>,
  ) => {
    const target = resolvePath(bareDir, path, cache);
    return listed.find((w) => resolvePath(bareDir, w.path, cache) === target);
  };

  const exists = (path: string) => {
    const out = powers.process({ executable: "test", args: ["-e", path], cwd: workspacesRoot });
    lastAt = out.startedAt;
    return out.exitCode === 0;
  };

  const moveAside = (path: string, notes: string[]) => {
    if (!exists(path)) return;
    const stamp = lastAt.replace(/\.\d+/, "").replace(/[-:]/g, "");
    let aside = `${path}+orphan-${stamp}`;
    for (let n = 1; exists(aside); n += 1) aside = `${path}+orphan-${stamp}-${String(n)}`;
    const out = powers.process({
      executable: "mv",
      args: ["--", path, aside],
      cwd: workspacesRoot,
    });
    lastAt = out.startedAt;
    if (out.exitCode === 0) notes.push(`moved ${path} aside to ${aside}; it was not a worktree`);
  };

  const unlocked = (id: Segment, final: WorktreeEntry | undefined, notes: string[]) => {
    if (final?.locked !== true) return false;
    git(repoDir(id), "worktree", ["unlock", "--", final.path]);
    notes.push(`unlocked ${final.path}; it was left locked by an earlier add`);
    git(repoDir(id), "worktree", ["prune"]);
    return true;
  };

  const ensureWorktree = (
    id: Segment,
    seat: Segment,
    branch: Branch,
    base: Branch,
    notes: string[],
  ) => {
    const dir = repoDir(id);
    const path = worktreeDir(seat, id);
    const staging = stagingDir(seat, id);
    const resolvedCache = new Map<string, string>();
    const resolvedPath = resolvePath(dir, path, resolvedCache);
    git(dir, "worktree", ["prune"]);
    const before = worktrees(id);
    const listed = unlocked(id, entryAt(dir, before, path, resolvedCache), notes)
      ? worktrees(id)
      : before;
    const final = entryAt(dir, listed, path, resolvedCache);
    if (final !== undefined) {
      keepFinal(final, branch);
      git(dir, "config", ["--", branchConfigKey(seat, resolvedPath), branch]);
      return;
    }
    const leftover = entryAt(dir, listed, staging, resolvedCache);
    if (leftover !== undefined) {
      if (leftover.locked) git(dir, "worktree", ["unlock", "--", leftover.path]);
      git(dir, "worktree", ["remove", "--force", "--force", "--", leftover.path]);
    }
    moveAside(staging, notes);
    moveAside(path, notes);
    git(dir, "config", ["--", branchConfigKey(seat, resolvedPath), branch]);
    const branchExists =
      run(dir, "rev-parse", ["--verify", "--quiet", `refs/heads/${branch}`]).exitCode === 0;
    git(
      dir,
      "worktree",
      branchExists
        ? ["add", "--quiet", "--", staging, branch]
        : ["add", "--quiet", "-b", branch, "--", staging, `origin/${base}`],
    );
    git(dir, "worktree", ["move", "--", staging, path]);
  };

  const isRepo = (id: Segment) =>
    run(reposRoot, "rev-parse", ["--resolve-git-dir", `${id}.git`]).exitCode === 0;

  const readAssignedBranch = (id: Segment, seat: Segment): string | undefined => {
    const dir = repoDir(id);
    const rawPath = worktreeDir(seat, id);
    const resolvedPath = resolvePath(dir, rawPath, new Map());
    const keys =
      resolvedPath === rawPath
        ? [branchConfigKey(seat, resolvedPath)]
        : [branchConfigKey(seat, resolvedPath), branchConfigKey(seat, rawPath)];
    for (const key of keys) {
      const out = run(dir, "config", ["--get", "--", key]);
      if (out.exitCode === 1) continue;
      if (out.exitCode !== 0) throw configErr(out);
      const value = out.stdout.trim();
      if (value.length > 0) return value;
    }
    return undefined;
  };

  const removeRepoSeat = (id: Segment, seat: Segment, assigned: string | undefined) => {
    const dir = repoDir(id);
    const resolvedCache = new Map<string, string>();
    git(dir, "worktree", ["prune"]);
    let listed = worktrees(id);
    const rawPath = worktreeDir(seat, id);
    const targets = [rawPath, stagingDir(seat, id)] as const;
    if (
      targets.some((t) => {
        const entry = entryAt(dir, listed, t, resolvedCache);
        if (entry?.locked !== true) return false;
        git(dir, "worktree", ["unlock", "--", entry.path]);
        return true;
      })
    ) {
      git(dir, "worktree", ["prune"]);
      listed = worktrees(id);
    }
    for (const t of targets) {
      const entry = entryAt(dir, listed, t, resolvedCache);
      if (entry !== undefined)
        git(dir, "worktree", ["remove", "--force", "--force", "--", entry.path]);
    }
    git(dir, "worktree", ["prune"]);
    if (assigned !== undefined && !assigned.startsWith("-")) {
      const inUse = worktrees(id).some((w) => w.branch === `refs/heads/${assigned}`);
      const refExists =
        run(dir, "rev-parse", ["--verify", "--quiet", `refs/heads/${assigned}`]).exitCode === 0;
      if (!inUse && refExists) git(dir, "branch", ["-D", "--", assigned]);
    }
    const resolvedPath = resolvePath(dir, rawPath, resolvedCache);
    const keys =
      resolvedPath === rawPath
        ? [branchConfigKey(seat, resolvedPath)]
        : [branchConfigKey(seat, resolvedPath), branchConfigKey(seat, rawPath)];
    for (const key of keys) {
      const unset = run(dir, "config", ["--unset-all", "--", key]);
      if (unset.exitCode !== 0 && unset.exitCode !== 5) throw configErr(unset);
    }
  };

  return {
    prepare({ seat, branch, repos }) {
      const s = segment("seat", seat);
      const parsed = repos.map((r) => ({
        id: segment("repo id", r.id),
        url: noOption("url", r.url),
        base: noOption("base", r.base),
      }));
      const rawBranch = noOption("branch", branch);
      const { rootKey, seatRel } = resolveSeatTarget(s);
      powers.files.checkWritable(rootKey, seatRel);
      const b = branchName("branch", rawBranch);
      const checked = parsed.map((r) => ({ ...r, base: branchName("base", r.base) }));
      const notes: string[] = [];
      const prepared = checked.map((r) => {
        ensureRepo(r.id, r.url);
        fetch(r.id, s);
        ensureWorktree(r.id, s, b, r.base, notes);
        return { id: r.id, dir: worktreeDir(s, r.id), branch: b };
      });
      return { dir: `${workspacesRoot}/${s}`, repos: prepared, notes };
    },
    remove({ seat, repos, branch }) {
      const s = segment("seat", seat);
      const repoIds = repos.map((r) => segment("repo id", r));
      const rawBranch = branch !== undefined ? noOption("branch", branch) : undefined;
      const { rootKey, seatRel } = resolveSeatTarget(s);
      powers.files.checkWritable(rootKey, seatRel);
      const explicitBranch = rawBranch !== undefined ? branchName("branch", rawBranch) : undefined;
      const plan = repoIds.filter(isRepo).map((id) => {
        const stored = readAssignedBranch(id, s);
        if (stored !== undefined && explicitBranch !== undefined && stored !== explicitBranch) {
          throw new GitWorkspaceError(
            "INVALID_REF",
            `seat ${s} in repo ${id} owns branch ${stored}, not ${explicitBranch}`,
          );
        }
        return { id, assigned: stored ?? explicitBranch };
      });
      for (const { id, assigned } of plan) removeRepoSeat(id, s, assigned);
      powers.files.removeDir(rootKey, seatRel);
    },
  };
}

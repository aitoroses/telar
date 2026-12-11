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
    readonly sharedFiles?: Readonly<Record<string, string>>;
  }): PreparedWorkspace;
  remove(input: { readonly seat: string; readonly repos: readonly string[] }): void;
}

function escapeTomlBasicString(value: string): string {
  return JSON.stringify(value).replaceAll(String.fromCharCode(0x7f), "\\u007f");
}

/** Returns a `sharedFiles` entry configuring Cargo's `build.target-dir` to `targetDir`. */
export function sharedCargoTargetConfig(targetDir: string): Readonly<Record<string, string>> {
  if (targetDir.length === 0) {
    throw new GitWorkspaceError("INVALID_SEGMENT", "targetDir must be non-empty");
  }
  return {
    ".cargo/config.toml": `[build]\ntarget-dir = ${escapeTomlBasicString(targetDir)}\n`,
  };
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

/** The process grants `gitWorkspace` needs: each `git` subcommand, `git branch -D`, `rmdir` for fallback seat dirs, and `test -e` and `mv --` to move a leftover directory aside. */
export const GIT_WORKSPACE_GRANT: readonly ProcessGrantDecl[] = [
  ...SUBCOMMANDS.map((sub) => ({
    executable: "git",
    argsPrefix: [sub],
  })),
  { executable: "git", argsPrefix: ["branch", "-D"] },
  { executable: "rmdir", argsPrefix: [] },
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

function parseWorktrees(porcelain: string): readonly WorktreeEntry[] {
  return porcelain
    .split("\n\n")
    .map((block) => block.split("\n"))
    .flatMap((lines) => {
      const path = lines.find((l) => l.startsWith("worktree "))?.slice("worktree ".length);
      const branch = lines.find((l) => l.startsWith("branch "))?.slice("branch ".length);
      const locked = lines.some((l) => l === "locked" || l.startsWith("locked "));
      return path === undefined ? [] : [{ path, branch, locked }];
    });
}

const entryAt = (listed: readonly WorktreeEntry[], seat: string, name: string) =>
  listed.find((w) => w.path.endsWith(`/${seat}/${name}`));

function keepFinal(final: WorktreeEntry, branch: Branch): void {
  if (final.branch === `refs/heads/${branch}`) return;
  const on = final.branch?.replace(/^refs\/heads\//, "") ?? "a detached HEAD";
  throw new GitWorkspaceError(
    "GIT_COMMAND_FAILED",
    `${final.path} is a worktree on ${on}, not ${branch}`,
  );
}

function isUngrantedFiles(err: unknown): boolean {
  return (
    err instanceof PowerError &&
    err.code === "GRANT_REFUSED" &&
    !err.message.includes("symlink rejected")
  );
}

/** Gives each seat its own worktree of one or more repos, under `roots`, through `powers.process` and `git` only. */
export function gitWorkspace(powers: WorldPowers, roots: GitWorkspaceRoots): GitWorkspace {
  let lastAt = "";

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
    const out = run(roots.repos, "check-ref-format", ["--branch", value]);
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

  const repoDir = (id: Segment) => `${roots.repos}/${id}.git`;
  const worktreeDir = (seat: Segment, id: Segment) => `${roots.workspaces}/${seat}/${id}`;

  const ensureRepo = (id: Segment, url: string) => {
    git(roots.repos, "init", ["--quiet", "--bare", "--", `${id}.git`]);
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

  const worktrees = (id: Segment) =>
    parseWorktrees(git(repoDir(id), "worktree", ["list", "--porcelain"]));

  const exists = (path: string) => {
    const out = powers.process({ executable: "test", args: ["-e", path], cwd: roots.workspaces });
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
      cwd: roots.workspaces,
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
    git(dir, "worktree", ["prune"]);
    const before = worktrees(id);
    const listed = unlocked(id, entryAt(before, seat, id), notes) ? worktrees(id) : before;
    const final = entryAt(listed, seat, id);
    if (final !== undefined) return keepFinal(final, branch);
    const path = worktreeDir(seat, id);
    const staging = `${roots.workspaces}/${seat}/+adding-${id}`;
    const leftover = entryAt(listed, seat, `+adding-${id}`);
    if (leftover !== undefined) {
      run(dir, "worktree", ["unlock", "--", leftover.path]);
      git(dir, "worktree", ["remove", "--force", "--force", "--", leftover.path]);
    }
    moveAside(staging, notes);
    moveAside(path, notes);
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
    run(roots.repos, "rev-parse", ["--resolve-git-dir", `${id}.git`]).exitCode === 0;

  const workspacesRootName =
    Object.entries(powers.roots).find(([, p]) => p === roots.workspaces)?.[0] ?? "workspaces";

  const ensureSharedFiles = (sharedFiles: Readonly<Record<string, string>> | undefined) => {
    if (sharedFiles === undefined) return;
    for (const [relPath, content] of Object.entries(sharedFiles)) {
      if (powers.files.read(workspacesRootName, relPath) !== content) {
        powers.files.write(workspacesRootName, relPath, content);
      }
    }
  };

  return {
    prepare({ seat, branch, repos, sharedFiles }) {
      const s = segment("seat", seat);
      const parsed = repos.map((r) => ({
        id: segment("repo id", r.id),
        url: noOption("url", r.url),
        base: noOption("base", r.base),
      }));
      const b = branchName("branch", branch);
      const checked = parsed.map((r) => ({ ...r, base: branchName("base", r.base) }));
      ensureSharedFiles(sharedFiles);
      const notes: string[] = [];
      const prepared = checked.map((r) => {
        ensureRepo(r.id, r.url);
        fetch(r.id, s);
        ensureWorktree(r.id, s, b, r.base, notes);
        return { id: r.id, dir: worktreeDir(s, r.id), branch: b };
      });
      return { dir: `${roots.workspaces}/${s}`, repos: prepared, notes };
    },
    remove({ seat, repos }) {
      const s = segment("seat", seat);
      const repoIds = repos.map((r) => segment("repo id", r));
      for (const id of repoIds) {
        if (!isRepo(id)) continue;
        const dir = repoDir(id);
        git(dir, "worktree", ["prune"]);
        const listed = worktrees(id);
        const targets = [entryAt(listed, s, id), entryAt(listed, s, `+adding-${id}`)].filter(
          (w): w is WorktreeEntry => w !== undefined,
        );
        const branches = new Set<string>();
        for (const entry of targets) {
          if (entry.branch?.startsWith("refs/heads/")) {
            branches.add(entry.branch.slice("refs/heads/".length));
          }
          if (entry.locked) {
            git(dir, "worktree", ["unlock", "--", entry.path]);
          }
          git(dir, "worktree", ["remove", "--force", "--force", "--", entry.path]);
        }
        git(dir, "worktree", ["prune"]);
        if (branches.size > 0) {
          const remaining = worktrees(id);
          for (const branch of branches) {
            const ref = `refs/heads/${branch}`;
            const inUse = remaining.some((w) => w.branch === ref);
            if (!inUse && run(dir, "rev-parse", ["--verify", "--quiet", ref]).exitCode === 0) {
              git(dir, "branch", ["-D", "--", branch]);
            }
          }
        }
      }
      const seatDir = `${roots.workspaces}/${s}`;
      let usedFilesRemove = false;
      try {
        powers.files.removeDir(workspacesRootName, s);
        usedFilesRemove = true;
      } catch (err) {
        if (!isUngrantedFiles(err)) {
          throw err;
        }
      }
      if (!usedFilesRemove && exists(seatDir)) {
        powers.process({ executable: "rmdir", args: [s], cwd: roots.workspaces });
      }
      if (exists(seatDir)) {
        throw new GitWorkspaceError(
          "GIT_COMMAND_FAILED",
          `failed to remove seat workspace directory ${seatDir}`,
        );
      }
    },
  };
}

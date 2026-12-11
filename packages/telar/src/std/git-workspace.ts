import { parseIsoUtc } from "../iso.js";
import { PowerError, type WorldPowers, type WorldProcessResult } from "../powers.js";
import type { ProcessGrantDecl } from "../types.js";

export type GitWorkspaceErrorCode =
  | "INVALID_SEGMENT"
  | "INVALID_REF"
  | "INVALID_ROOT"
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
type Subcommand = (typeof SUBCOMMANDS)[number];
type GitCommand = Subcommand | "branch";

/** The process grants `gitWorkspace` needs: each `git` subcommand (including `git branch -D` for assigned-branch cleanup), plus `test -e` and `mv --` to move a leftover directory aside. Seat directory removal uses `powers.files.removeDir`. */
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

const entryAt = (listed: readonly WorktreeEntry[], seatPath: string, name: string) =>
  listed.find((w) => w.path.endsWith(`/${seatPath}/${name}`));

const seatBranchKey = (seat: Segment) => `telar-workspace.${seat}.branch`;

interface ResolvedWorkspaceRoot {
  readonly rootName: string;
  readonly rootPath: string;
  readonly relPrefix: string;
}

const RESERVED_ROOTS: ReadonlySet<string> = new Set(["config", "artifacts"]);

function hasControlChar(raw: string): boolean {
  for (let i = 0; i < raw.length; i += 1) {
    const code = raw.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return true;
  }
  return false;
}

function cleanAbsolute(raw: string): string | undefined {
  if (!raw.startsWith("/") || hasControlChar(raw)) return undefined;
  const trimmed = raw.replace(/\/+$/, "");
  if (trimmed.length === 0) return undefined;
  const parts = trimmed.slice(1).split("/");
  if (parts.some((p) => p.length === 0 || p === "." || p === "..")) return undefined;
  return trimmed;
}

function resolveWorkspaceRoot(powers: WorldPowers, workspaces: string): ResolvedWorkspaceRoot {
  const cleanWs = cleanAbsolute(workspaces);
  if (cleanWs === undefined) {
    throw new GitWorkspaceError(
      "INVALID_ROOT",
      `workspaces root ${JSON.stringify(workspaces)} must be a clean absolute path inside a granted root`,
    );
  }
  let best: ResolvedWorkspaceRoot | undefined;
  for (const [rootName, rawRoot] of Object.entries(powers.roots)) {
    if (RESERVED_ROOTS.has(rootName)) continue;
    const rootPath = cleanAbsolute(rawRoot);
    if (rootPath === undefined) continue;
    if (cleanWs !== rootPath && !cleanWs.startsWith(`${rootPath}/`)) continue;
    if (best !== undefined && rootPath.length <= best.rootPath.length) continue;
    const relPrefix = cleanWs === rootPath ? "" : cleanWs.slice(rootPath.length + 1);
    best = { rootName, rootPath, relPrefix };
  }
  if (best === undefined) {
    throw new GitWorkspaceError(
      "INVALID_ROOT",
      `workspaces root ${JSON.stringify(workspaces)} is not inside a writable granted root in powers.roots`,
    );
  }
  return best;
}

function assertFilesWriteGrant(powers: WorldPowers, rootName: string): void {
  const mode = powers.files.mode?.(rootName);
  if (mode === "read-write") return;
  throw new PowerError(
    "GRANT_REFUSED",
    mode === "read"
      ? `root ${JSON.stringify(rootName)} is granted read-only; grant mode "read-write" in roster.grants`
      : `root ${JSON.stringify(rootName)} is not granted read-write files access in roster.grants`,
  );
}

const seatRel = (ws: ResolvedWorkspaceRoot, seat: Segment) =>
  ws.relPrefix.length > 0 ? `${ws.relPrefix}/${seat}` : seat;

const seatDir = (ws: ResolvedWorkspaceRoot, seat: Segment) => `${ws.rootPath}/${seatRel(ws, seat)}`;

const worktreeDir = (ws: ResolvedWorkspaceRoot, seat: Segment, id: Segment) =>
  `${seatDir(ws, seat)}/${id}`;

const seatMatchPath = (ws: ResolvedWorkspaceRoot, seat: Segment) => {
  const base = ws.rootPath.slice(ws.rootPath.lastIndexOf("/") + 1);
  return `${base}/${seatRel(ws, seat)}`;
};

function keepFinal(final: WorktreeEntry, branch: Branch): void {
  if (final.branch === `refs/heads/${branch}`) return;
  const on = final.branch?.replace(/^refs\/heads\//, "") ?? "a detached HEAD";
  throw new GitWorkspaceError(
    "GIT_COMMAND_FAILED",
    `${final.path} is a worktree on ${on}, not ${branch}`,
  );
}

/** Gives each seat its own worktree of one or more repos, under `roots`, through `powers.process`, `powers.files.removeDir`, and `git`. */
export function gitWorkspace(powers: WorldPowers, roots: GitWorkspaceRoots): GitWorkspace {
  let lastAt = "";

  const run = (cwd: string, sub: GitCommand, args: readonly string[], stdin?: string) => {
    const out: WorldProcessResult = powers.process({
      executable: "git",
      args: [sub, ...args],
      cwd,
      ...(stdin !== undefined ? { stdin } : {}),
    });
    lastAt = out.startedAt;
    return out;
  };
  const git = (cwd: string, sub: GitCommand, args: readonly string[], stdin?: string): string => {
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
  const readAssignedBranch = (dir: string, seat: Segment): Branch | undefined => {
    const out = run(dir, "config", ["--get", "--", seatBranchKey(seat)]);
    if (out.exitCode !== 0) return undefined;
    const raw = out.stdout.trim();
    return raw.length > 0 && !raw.startsWith("-") && isBranch(raw) ? raw : undefined;
  };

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

  const exists = (cwd: string, path: string) => {
    const out = powers.process({ executable: "test", args: ["-e", path], cwd });
    lastAt = out.startedAt;
    return out.exitCode === 0;
  };

  const moveAside = (cwd: string, path: string, notes: string[]) => {
    if (!exists(cwd, path)) return;
    const stamp = lastAt.replace(/\.\d+/, "").replace(/[-:]/g, "");
    let aside = `${path}+orphan-${stamp}`;
    for (let n = 1; exists(cwd, aside); n += 1) aside = `${path}+orphan-${stamp}-${String(n)}`;
    const out = powers.process({
      executable: "mv",
      args: ["--", path, aside],
      cwd,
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
    ws: ResolvedWorkspaceRoot,
    id: Segment,
    seat: Segment,
    branch: Branch,
    base: Branch,
    notes: string[],
  ) => {
    const dir = repoDir(id);
    const matchPath = seatMatchPath(ws, seat);
    git(dir, "worktree", ["prune"]);
    const before = worktrees(id);
    const listed = unlocked(id, entryAt(before, matchPath, id), notes) ? worktrees(id) : before;
    const final = entryAt(listed, matchPath, id);
    if (final !== undefined) {
      keepFinal(final, branch);
      git(dir, "config", ["--", seatBranchKey(seat), branch]);
      return;
    }
    const path = worktreeDir(ws, seat, id);
    const staging = `${seatDir(ws, seat)}/+adding-${id}`;
    const leftover = entryAt(listed, matchPath, `+adding-${id}`);
    if (leftover !== undefined) {
      run(dir, "worktree", ["unlock", "--", leftover.path]);
      git(dir, "worktree", ["remove", "--force", "--force", "--", leftover.path]);
    }
    moveAside(ws.rootPath, staging, notes);
    moveAside(ws.rootPath, path, notes);
    git(dir, "config", ["--", seatBranchKey(seat), branch]);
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

  return {
    prepare({ seat, branch, repos }) {
      const ws = resolveWorkspaceRoot(powers, roots.workspaces);
      const s = segment("seat", seat);
      const parsed = repos.map((r) => ({
        id: segment("repo id", r.id),
        url: noOption("url", r.url),
        base: noOption("base", r.base),
      }));
      noOption("branch", branch);
      assertFilesWriteGrant(powers, ws.rootName);
      const b = branchName("branch", branch);
      const checked = parsed.map((r) => ({ ...r, base: branchName("base", r.base) }));
      const notes: string[] = [];
      const prepared = checked.map((r) => {
        ensureRepo(r.id, r.url);
        fetch(r.id, s);
        ensureWorktree(ws, r.id, s, b, r.base, notes);
        return { id: r.id, dir: worktreeDir(ws, s, r.id), branch: b };
      });
      return { dir: seatDir(ws, s), repos: prepared, notes };
    },
    remove({ seat, repos, branch }) {
      const ws = resolveWorkspaceRoot(powers, roots.workspaces);
      const s = segment("seat", seat);
      const ids = repos.map((r) => segment("repo id", r));
      if (branch !== undefined) noOption("branch", branch);
      assertFilesWriteGrant(powers, ws.rootName);
      const explicitBranch = branch === undefined ? undefined : branchName("branch", branch);
      const rel = seatRel(ws, s);
      const matchPath = seatMatchPath(ws, s);
      for (const id of ids) {
        if (!isRepo(id)) continue;
        const dir = repoDir(id);
        git(dir, "worktree", ["prune"]);
        const listed = worktrees(id);
        for (const name of [id, `+adding-${id}`]) {
          const wt = entryAt(listed, matchPath, name);
          if (wt === undefined) continue;
          if (wt.locked) run(dir, "worktree", ["unlock", "--", wt.path]);
          git(dir, "worktree", ["remove", "--force", "--force", "--", wt.path]);
        }
        git(dir, "worktree", ["prune"]);
        const assigned = explicitBranch ?? readAssignedBranch(dir, s);
        if (assigned !== undefined) {
          const inUse = worktrees(id).some((w) => w.branch === `refs/heads/${assigned}`);
          const existsRef =
            run(dir, "rev-parse", ["--verify", "--quiet", `refs/heads/${assigned}`]).exitCode === 0;
          if (!inUse && existsRef) git(dir, "branch", ["-D", "--", assigned]);
        }
        run(dir, "config", ["--unset-all", "--", seatBranchKey(s)]);
      }
      powers.files.removeDir(ws.rootName, rel);
    },
  };
}

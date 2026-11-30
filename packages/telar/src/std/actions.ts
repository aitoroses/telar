import {
  ActionError,
  declareAction,
  defineAction,
  type Action,
  type RunnableAction,
} from "../pieces.js";
import type { WorldPowers, WorldProcessResult } from "../powers.js";
import {
  contract,
  t,
  type Contract,
  type FieldSchemaMap,
  type OptionalType,
  type StructContract,
  type TypeDef,
} from "../schema.js";

type Str = TypeDef<string>;
type Int = TypeDef<number>;
type Opt<T> = OptionalType<TypeDef<T>>;
type In<F extends FieldSchemaMap> = StructContract<string, F>;

type ProcessIn = {
  readonly executable: Str;
  readonly args: Opt<readonly string[]>;
  readonly cwd: Opt<string>;
};
type ProcessOut = { readonly exitCode: Int; readonly stdout: Str; readonly stderr: Str };
type GitFetchIn = { readonly repoDir: Str; readonly remote: Opt<string>; readonly rev: Str };
type GitFetchOut = { readonly fetched: Str; readonly stdout: Str };
type GitGrepCountIn = {
  readonly repoDir: Str;
  readonly pattern: Str;
  readonly paths: Opt<readonly string[]>;
};
type GitGrepCountRow = { readonly file: string; readonly count: number };
type NetworkIn = {
  readonly scheme: Opt<"http" | "https">;
  readonly authority: Str;
  readonly method: Opt<"GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE">;
  readonly path: Str;
  readonly body: Opt<string>;
  readonly secretRef: Opt<string>;
};
type NetworkOut = { readonly status: Int; readonly body: Str };
type ReadingPin = { readonly branch: string; readonly head: string };
type GitPushIn = {
  readonly repoDir: Str;
  readonly repo: Str;
  readonly branch: Str;
  readonly remote: Opt<string>;
  readonly refspec: Opt<string>;
  readonly force: Opt<boolean>;
  readonly openReadingHeads: Opt<readonly ReadingPin[]>;
};
type GitPushOut = {
  readonly repo: Str;
  readonly remote: Str;
  readonly branch: Str;
  readonly localHead: Str;
  readonly stdout: Str;
  readonly stderr: Str;
};
type GithubApiIn = {
  readonly apiScheme: Opt<"http" | "https">;
  readonly apiAuthority: Opt<string>;
  readonly secretRef: Opt<string>;
};
type GithubChecksIn = GithubApiIn & { readonly repo: Str; readonly head: Str };
type GithubCheckRow = { readonly name: string; readonly state: "green" | "pending" | "failed" };
type GithubMergeIn = GithubApiIn & {
  readonly repo: Str;
  readonly pr: Int;
  readonly head: Str;
  readonly method: Opt<"merge" | "squash" | "rebase">;
  readonly requiredChecks: Opt<readonly string[]>;
  readonly requiredReadings: Opt<number>;
  readonly readingHeads: Opt<readonly string[]>;
};
type GithubMergeOut = {
  readonly merged: TypeDef<boolean>;
  readonly sha: Str;
  readonly message: Str;
};

/** The std actions. `process`, `gitFetch` and `gitGrepCount` run in the installation; list them in `defineInstallation({ actions })`. The rest run in the host. */
export interface StdActions {
  readonly process: RunnableAction<
    "telar.std/action/process/1",
    In<ProcessIn>,
    StructContract<string, ProcessOut>
  >;
  readonly gitFetch: RunnableAction<
    "telar.std/action/git-fetch/1",
    In<GitFetchIn>,
    StructContract<string, GitFetchOut>
  >;
  readonly gitGrepCount: RunnableAction<
    "telar.std/action/git-grep-count/1",
    In<GitGrepCountIn>,
    Contract<string, TypeDef<readonly GitGrepCountRow[]>, readonly GitGrepCountRow[]>
  >;
  readonly network: Action<
    "telar.std/action/network/1",
    In<NetworkIn>,
    StructContract<string, NetworkOut>
  >;
  readonly gitPush: Action<
    "telar.std/action/git-push/1",
    In<GitPushIn>,
    StructContract<string, GitPushOut>
  >;
  readonly githubChecks: Action<
    "telar.std/action/github-checks/1",
    In<GithubChecksIn>,
    Contract<string, TypeDef<readonly GithubCheckRow[]>, readonly GithubCheckRow[]>
  >;
  readonly githubMerge: Action<
    "telar.std/action/github-merge/1",
    In<GithubMergeIn>,
    StructContract<string, GithubMergeOut>
  >;
}

const nonEmpty = (): Str => t.string({ nonEmpty: true });
const strings = (): Opt<readonly string[]> => t.optional(t.array(t.string()));
const scheme = (): Opt<"http" | "https"> => t.optional(t.enum(["http", "https"]));

function cleanRef(value: string, label: string): string {
  if (value === "" || value.startsWith("-") || value.startsWith("+") || !/^[!-~]+$/.test(value)) {
    throw new ActionError("INVALID_INPUT", `invalid ${label} ${JSON.stringify(value)}`);
  }
  return value;
}

function git(powers: WorldPowers, repoDir: string, args: readonly string[]): WorldProcessResult {
  return powers.process({ executable: "git", args, cwd: repoDir });
}

function gitFailed(out: WorldProcessResult): ActionError {
  return new ActionError("GIT_COMMAND_FAILED", out.stderr.trim());
}

function grepCounts(stdout: string): readonly GitGrepCountRow[] {
  return stdout
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .map((line) => {
      const at = line.lastIndexOf(":");
      const count = Number(line.slice(at + 1));
      if (at < 0 || !/^[0-9]+$/.test(line.slice(at + 1)) || !Number.isSafeInteger(count)) {
        throw new ActionError(
          "GIT_COMMAND_FAILED",
          `unexpected git grep line ${JSON.stringify(line)}`,
        );
      }
      return { file: line.slice(0, at), count };
    });
}

const runProcess = defineAction({
  id: "telar.std/action/process/1",
  input: contract("std-process-in", {
    executable: nonEmpty(),
    args: strings(),
    cwd: t.optional(t.string()),
  }),
  output: contract("std-process-out", {
    exitCode: t.int(),
    stdout: t.string(),
    stderr: t.string(),
  }),
  run: ({ executable, args, cwd }, powers) => {
    const out = powers.process({
      executable,
      ...(args !== undefined ? { args } : {}),
      ...(cwd !== undefined ? { cwd } : {}),
    });
    return { exitCode: out.exitCode, stdout: out.stdout, stderr: out.stderr };
  },
});

const gitFetch = defineAction({
  id: "telar.std/action/git-fetch/1",
  input: contract("std-git-fetch-in", {
    repoDir: nonEmpty(),
    remote: t.optional(t.string()),
    rev: nonEmpty(),
  }),
  output: contract("std-git-fetch-out", { fetched: t.string(), stdout: t.string() }),
  run: ({ repoDir, remote, rev }, powers) => {
    const args = ["fetch", "-q", cleanRef(remote ?? "origin", "remote"), cleanRef(rev, "rev")];
    const out = git(powers, repoDir, args);
    if (out.exitCode !== 0) throw gitFailed(out);
    return { fetched: rev, stdout: out.stdout };
  },
});

const gitGrepCount = defineAction({
  id: "telar.std/action/git-grep-count/1",
  input: contract("std-git-grep-count-in", {
    repoDir: nonEmpty(),
    pattern: nonEmpty(),
    paths: strings(),
  }),
  output: contract(
    "std-git-grep-count-out",
    t.array(t.struct({ file: t.string(), count: t.int({ min: 0 }) })),
  ),
  run: ({ repoDir, pattern, paths }, powers) => {
    const out = git(powers, repoDir, ["grep", "-c", "-F", "--", pattern, ...(paths ?? [])]);
    if (out.exitCode === 1 && out.stderr.trim() === "") return [];
    if (out.exitCode !== 0) throw gitFailed(out);
    return grepCounts(out.stdout);
  },
});

const network = declareAction({
  id: "telar.std/action/network/1",
  input: contract("std-network-in", {
    scheme: scheme(),
    authority: nonEmpty(),
    method: t.optional(t.enum(["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"])),
    path: nonEmpty(),
    body: t.optional(t.string()),
    secretRef: t.optional(t.string({ nonEmpty: true })),
  }),
  output: contract("std-network-out", { status: t.int(), body: t.string() }),
});

const gitPush = declareAction({
  id: "telar.std/action/git-push/1",
  input: contract("std-git-push-in", {
    repoDir: nonEmpty(),
    repo: nonEmpty(),
    branch: nonEmpty(),
    remote: t.optional(t.string({ nonEmpty: true })),
    refspec: t.optional(t.string({ nonEmpty: true })),
    force: t.optional(t.boolean()),
    openReadingHeads: t.optional(t.array(t.struct({ branch: nonEmpty(), head: nonEmpty() }))),
  }),
  output: contract("std-git-push-out", {
    repo: t.string(),
    remote: t.string(),
    branch: t.string(),
    localHead: t.string(),
    stdout: t.string(),
    stderr: t.string(),
  }),
});

const githubApi = {
  apiScheme: scheme(),
  apiAuthority: t.optional(t.string({ nonEmpty: true })),
  secretRef: t.optional(t.string({ nonEmpty: true })),
};

const githubChecks = declareAction({
  id: "telar.std/action/github-checks/1",
  input: contract("std-github-checks-in", { ...githubApi, repo: nonEmpty(), head: nonEmpty() }),
  output: contract(
    "std-github-checks-out",
    t.array(t.struct({ name: t.string(), state: t.enum(["green", "pending", "failed"]) })),
  ),
});

const githubMerge = declareAction({
  id: "telar.std/action/github-merge/1",
  input: contract("std-github-merge-in", {
    ...githubApi,
    repo: nonEmpty(),
    pr: t.int({ min: 1 }),
    head: nonEmpty(),
    method: t.optional(t.enum(["merge", "squash", "rebase"])),
    requiredChecks: t.optional(t.array(nonEmpty())),
    requiredReadings: t.optional(t.int({ min: 0 })),
    readingHeads: t.optional(t.array(nonEmpty())),
  }),
  output: contract("std-github-merge-out", {
    merged: t.boolean(),
    sha: t.string(),
    message: t.string(),
  }),
});

export const stdActions: StdActions = Object.freeze({
  process: runProcess,
  gitFetch,
  gitGrepCount,
  network,
  gitPush,
  githubChecks,
  githubMerge,
});

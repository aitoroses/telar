import { ActionError, defineAction, type RunnableAction } from "../pieces.js";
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

/** The std actions. List any that a step calls in `defineInstallation({ actions })`. */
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
}

const nonEmpty = (): Str => t.string({ nonEmpty: true });
const strings = (): Opt<readonly string[]> => t.optional(t.array(t.string()));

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

export const stdActions: StdActions = Object.freeze({
  process: runProcess,
  gitFetch,
  gitGrepCount,
});

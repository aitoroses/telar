import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { TestProject } from "vitest/node";

const here = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(here, "..", "..", "..");

declare module "vitest" {
  export interface ProvidedContext {
    telarBin: string;
  }
}

export interface ResolveCargoTargetDirOptions {
  readonly repoRoot?: string;
  readonly env?: Readonly<Record<string, string | undefined>>;
  readonly readCargoMetadata?: (repoRoot: string) => string;
}

export interface ResolveTelarBinOptions extends ResolveCargoTargetDirOptions {
  readonly platform?: NodeJS.Platform;
  readonly exists?: (path: string) => boolean;
}

export interface EnsureTelarBinOptions extends ResolveTelarBinOptions {
  readonly buildTelar?: (repoRoot: string, env: NodeJS.ProcessEnv) => void;
}

function normalizedCargoEnv(env: Readonly<Record<string, string | undefined>>): NodeJS.ProcessEnv {
  const fromTargetEnv = env["CARGO_TARGET_DIR"];
  if (fromTargetEnv !== undefined && fromTargetEnv.length > 0) {
    return { ...env };
  }
  return Object.fromEntries(Object.entries(env).filter(([key]) => key !== "CARGO_TARGET_DIR"));
}

function readCargoMetadataFromCli(repoRoot: string): string {
  return execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps", "--locked"], {
    cwd: repoRoot,
    env: normalizedCargoEnv({ ...process.env, CARGO_TARGET_DIR: undefined }),
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
}

function buildTelarFromCli(repoRoot: string, env: NodeJS.ProcessEnv): void {
  execFileSync("cargo", ["build", "--locked", "-p", "telar-cli"], {
    cwd: repoRoot,
    env,
    stdio: "pipe",
  });
}

function parseTargetDirectory(metadataJson: string): string | undefined {
  const parsed: unknown = JSON.parse(metadataJson);
  if (typeof parsed !== "object" || parsed === null) {
    return undefined;
  }
  const targetDir: unknown = Reflect.get(parsed, "target_directory");
  return typeof targetDir === "string" && targetDir.length > 0 ? targetDir : undefined;
}

export function resolveCargoTargetDir(options: ResolveCargoTargetDirOptions = {}): string {
  const repoRoot = options.repoRoot ?? REPO_ROOT;
  const env = options.env ?? process.env;
  const fromTargetEnv = env["CARGO_TARGET_DIR"];
  if (fromTargetEnv !== undefined && fromTargetEnv.length > 0) {
    return resolve(repoRoot, fromTargetEnv);
  }
  const readCargoMetadata = options.readCargoMetadata ?? readCargoMetadataFromCli;
  try {
    const targetDir = parseTargetDirectory(readCargoMetadata(repoRoot));
    if (targetDir !== undefined) {
      return targetDir;
    }
  } catch {
    return join(repoRoot, "target");
  }
  return join(repoRoot, "target");
}

export function resolveTelarBin(options: ResolveTelarBinOptions = {}): string {
  const env = options.env ?? process.env;
  const exists = options.exists ?? existsSync;
  const fromEnv = env["TELAR"];
  if (fromEnv !== undefined && fromEnv.length > 0 && exists(fromEnv)) {
    return fromEnv;
  }
  const platform = options.platform ?? process.platform;
  const binaryName = platform === "win32" ? "telar.exe" : "telar";
  return join(resolveCargoTargetDir(options), "debug", binaryName);
}

export function ensureTelarBin(options: EnsureTelarBinOptions = {}): string {
  const repoRoot = options.repoRoot ?? REPO_ROOT;
  const env = options.env ?? process.env;
  const exists = options.exists ?? existsSync;
  const candidate = resolveTelarBin(options);
  if (!exists(candidate)) {
    const buildTelar = options.buildTelar ?? buildTelarFromCli;
    buildTelar(repoRoot, normalizedCargoEnv(env));
  }
  return candidate;
}

export function setup(project: TestProject): void {
  project.provide("telarBin", ensureTelarBin());
}

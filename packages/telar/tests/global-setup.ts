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

function readCargoMetadataFromCli(repoRoot: string): string {
  const env: NodeJS.ProcessEnv = Object.fromEntries(
    Object.entries(process.env).filter(([key]) => key !== "CARGO_TARGET_DIR"),
  );
  return execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps", "--locked"], {
    cwd: repoRoot,
    env,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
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

export function setup(project: TestProject): void {
  const candidate = resolveTelarBin();
  if (!existsSync(candidate)) {
    execFileSync("cargo", ["build", "--locked", "-p", "telar-cli"], {
      cwd: REPO_ROOT,
      stdio: "pipe",
    });
  }
  project.provide("telarBin", candidate);
}

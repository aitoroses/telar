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

export function setup(project: TestProject): void {
  const fromEnv = process.env["TELAR"];
  if (fromEnv !== undefined && fromEnv.length > 0 && existsSync(fromEnv)) {
    project.provide("telarBin", fromEnv);
    return;
  }
  const candidate = join(REPO_ROOT, "target", "debug", "telar");
  if (!existsSync(candidate)) {
    execFileSync("cargo", ["build", "--locked", "-p", "telar-cli"], {
      cwd: REPO_ROOT,
      stdio: "pipe",
    });
  }
  project.provide("telarBin", candidate);
}

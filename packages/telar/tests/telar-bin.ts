import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { TelarScenarioV1 } from "../src/scenario.js";
import type { TelarSpecV1 } from "../src/spec.js";

const here = dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT: string = resolve(here, "..", "..", "..");
export const PACKAGE_ROOT: string = resolve(here, "..");

let cachedBin: string | undefined;

export function telarBinary(): string {
  if (cachedBin !== undefined && existsSync(cachedBin)) {
    return cachedBin;
  }
  const candidate = join(REPO_ROOT, "target", "debug", "telar");
  if (!existsSync(candidate)) {
    execFileSync("cargo", ["build", "--locked", "-p", "telar-cli"], {
      cwd: REPO_ROOT,
      stdio: "pipe",
    });
  }
  cachedBin = candidate;
  return candidate;
}

export function withScratchDir<T>(prefix: string, fn: (dir: string) => T): T {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  try {
    return fn(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

export function admitWithTelar(spec: TelarSpecV1): { readonly showJson: string } {
  const bin = telarBinary();
  return withScratchDir("telar-spec-admit-", (dir) => {
    const specFile = join(dir, "spec.json");
    const trailFile = join(dir, "trail.sqlite");
    writeFileSync(specFile, JSON.stringify(spec, null, 2), "utf8");
    execFileSync(bin, ["apply", "--trail", trailFile, "--spec", specFile, "-"], {
      cwd: dir,
      input: "[]",
      encoding: "utf8",
      stdio: ["pipe", "pipe", "pipe"],
    });
    const showJson = execFileSync(bin, ["show", "--trail", trailFile, "--json"], {
      cwd: dir,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    return { showJson };
  });
}

export function runScenarioWithTelar(sc: TelarScenarioV1): {
  readonly runStdout: string;
  readonly replayStdout: string;
} {
  const bin = telarBinary();
  return withScratchDir("telar-scenario-run-", (dir) => {
    const scenarioFile = join(dir, "case.scenario.json");
    const trailFile = join(dir, "trail.sqlite");
    writeFileSync(scenarioFile, JSON.stringify(sc, null, 2), "utf8");
    execFileSync(bin, ["check", "scenario", scenarioFile], {
      cwd: dir,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    const runStdout = execFileSync(bin, ["scenario", "run", "--trail", trailFile, scenarioFile], {
      cwd: dir,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    const replayStdout = execFileSync(bin, ["scenario", "replay", trailFile], {
      cwd: dir,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    return { runStdout, replayStdout };
  });
}

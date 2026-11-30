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

/** An installation module named `fixture` whose `install:test` returns the one scenario. */
function installationOf(scenarioJson: string): string {
  return `const scenario = ${scenarioJson};
const spec = scenario.spec;
const tests = [{ scenario }];
export const fixture = { config: (settings) => settings };
export const declare = { type: "declare", v: 1, name: "fixture", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "install:admit") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:pack") return answer([]);
  if (frame.point === "install:test") return answer(tests);
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
`;
}

/** Checks the scenario with `telar check scenario`, then runs it with `telar test` in a fresh installation. */
export function testScenarioWithTelar(dir: string, scenarioJson: string): string {
  const bin = telarBinary();
  const scenarioFile = join(dir, "case.scenario.json");
  writeFileSync(scenarioFile, scenarioJson, "utf8");
  execFileSync(bin, ["check", "scenario", scenarioFile], {
    cwd: dir,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
  writeFileSync(join(dir, "installation.mjs"), installationOf(scenarioJson), "utf8");
  execFileSync(bin, ["init", "./installation.mjs"], {
    cwd: dir,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
  return execFileSync(bin, ["test"], {
    cwd: dir,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
}

export function runScenarioWithTelar(sc: TelarScenarioV1): string {
  return withScratchDir("telar-scenario-test-", (dir) =>
    testScenarioWithTelar(dir, JSON.stringify(sc, null, 2)),
  );
}
